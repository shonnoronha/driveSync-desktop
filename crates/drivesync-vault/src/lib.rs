//! Private folders (docs/PRIVATE-FOLDERS.md): the account's master secret and its recovery phrase, the keys
//! derived from it, and the encryption of file contents (the age v1 format) and of each file's checksum and
//! size (`sealedMeta`). It only reads and writes the streams it is given: no file system, no network.

use std::fmt;
use std::io::{ErrorKind, Read, Write};

use age::secrecy::ExposeSecret;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use bech32::{Bech32, Hrp};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use hkdf::Hkdf;
use rand::TryRng;
use rand::seq::index::sample;
use sha2::Sha256;
use zeroize::Zeroizing;

/// `role` of a private pair folder in Drive. Versions without private folders look for `pair` only, so they
/// never see these folders (and never sync encrypted bytes as if they were the real files).
pub const ROLE_PRIVATE_PAIR: &str = "privatePair";
/// On a private pair folder: the vault id of the key that opens it.
pub const KEY_VAULT_ID: &str = "vaultId";
/// On every file in a private folder.
pub const KEY_ENCRYPTION: &str = "encryption";
pub const ENCRYPTION_AGE_V1: &str = "age-v1";
/// On every file in a private folder: its real checksum and size, encrypted.
pub const KEY_SEALED_META: &str = "sealedMeta";
/// Encrypted files are uploaded as plain bytes, so Drive doesn't try to preview them.
pub const ENCRYPTED_MIME_TYPE: &str = "application/octet-stream";
/// Words in a recovery phrase.
pub const PHRASE_WORDS: usize = 24;

const HKDF_SALT: &[u8] = b"drive-sync";
const INFO_AGE: &[u8] = b"drive-sync/v1/age-x25519";
const INFO_METADATA: &[u8] = b"drive-sync/v1/metadata";
const INFO_VAULT_ID: &[u8] = b"drive-sync/v1/vault-id";
const META_AAD: &[u8] = b"drive-sync/v1/sealed-meta";
const META_PLAIN_LEN: usize = 16 + 8;
const NONCE_LEN: usize = 24;
const AGE_SECRET_KEY_HRP: &str = "age-secret-key-";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VaultError {
    /// Not 24 words of the list, or a word mistyped (the phrase has a checksum).
    BadPhrase(String),
    /// The wrong key, or data that was changed or damaged.
    CantDecrypt(String),
    /// Reading the input or writing the output failed.
    Io(String),
}

impl fmt::Display for VaultError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            VaultError::BadPhrase(m) => write!(f, "That recovery phrase isn't right: {m}"),
            VaultError::CantDecrypt(m) => write!(f, "Can't decrypt: {m}"),
            VaultError::Io(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for VaultError {}

/// The account's 32-byte master secret: every key of its private folders comes from it. Wiped from memory
/// when dropped, and never printed.
pub struct MasterSecret(Zeroizing<[u8; 32]>);

impl fmt::Debug for MasterSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MasterSecret(<hidden>)")
    }
}

impl MasterSecret {
    /// A new secret from the operating system's random number generator.
    pub fn generate() -> Self {
        let mut bytes = Zeroizing::new([0u8; 32]);
        os_random(&mut bytes[..]);
        MasterSecret(bytes)
    }

    pub fn from_bytes(bytes: [u8; 32]) -> Self {
        MasterSecret(Zeroizing::new(bytes))
    }

    /// The secret back from its 24 words. Case and extra spaces don't matter; a mistyped word fails the
    /// phrase's checksum.
    pub fn from_phrase(phrase: &str) -> Result<Self, VaultError> {
        let normalized = Zeroizing::new(
            phrase
                .split_whitespace()
                .map(str::to_lowercase)
                .collect::<Vec<_>>()
                .join(" "),
        );
        let words = normalized.split(' ').filter(|w| !w.is_empty()).count();
        if words != PHRASE_WORDS {
            return Err(VaultError::BadPhrase(format!(
                "it has {words} words; it should have {PHRASE_WORDS}"
            )));
        }
        let mnemonic = bip39::Mnemonic::parse_normalized(&normalized).map_err(|e| {
            VaultError::BadPhrase(match e {
                bip39::Error::UnknownWord(i) => format!("word {} isn't on the list", i + 1),
                bip39::Error::InvalidChecksum => "a word is wrong or out of order".into(),
                other => other.to_string(),
            })
        })?;
        let (entropy, len) = mnemonic.to_entropy_array();
        let entropy = Zeroizing::new(entropy);
        let bytes: [u8; 32] = entropy[..len]
            .try_into()
            .map_err(|_| VaultError::BadPhrase("it holds the wrong amount of data".into()))?;
        Ok(MasterSecret::from_bytes(bytes))
    }

    /// The secret as 24 words, for the recovery kit.
    pub fn phrase(&self) -> RecoveryPhrase {
        let mnemonic =
            bip39::Mnemonic::from_entropy(&self.0[..]).expect("32 bytes is a valid length");
        RecoveryPhrase(Zeroizing::new(mnemonic.words().map(String::from).collect()))
    }

    /// For the OS keyring: the secret as unpadded base64url.
    pub fn to_storage(&self) -> Zeroizing<String> {
        Zeroizing::new(URL_SAFE_NO_PAD.encode(&self.0[..]))
    }

    pub fn from_storage(stored: &str) -> Result<Self, VaultError> {
        let bytes = Zeroizing::new(
            URL_SAFE_NO_PAD
                .decode(stored.trim())
                .map_err(|_| VaultError::BadPhrase("the stored key is damaged".into()))?,
        );
        let array: [u8; 32] = bytes[..]
            .try_into()
            .map_err(|_| VaultError::BadPhrase("the stored key is damaged".into()))?;
        Ok(MasterSecret::from_bytes(array))
    }

    /// Every key of the account's private folders.
    pub fn keys(&self) -> VaultKeys {
        let hkdf = Hkdf::<Sha256>::new(Some(HKDF_SALT), &self.0[..]);
        let expand = |info: &[u8], out: &mut [u8]| {
            hkdf.expand(info, out)
                .expect("lengths are far below HKDF's limit")
        };

        let mut age_secret = Zeroizing::new([0u8; 32]);
        expand(INFO_AGE, &mut age_secret[..]);
        let encoded = Zeroizing::new(
            bech32::encode::<Bech32>(
                Hrp::parse(AGE_SECRET_KEY_HRP).expect("the prefix is valid"),
                &age_secret[..],
            )
            .expect("32 bytes fit")
            .to_uppercase(),
        );
        let identity: age::x25519::Identity =
            encoded.parse().expect("32 bytes make a valid identity");

        let mut metadata = Zeroizing::new([0u8; 32]);
        expand(INFO_METADATA, &mut metadata[..]);

        let mut id = [0u8; 16];
        expand(INFO_VAULT_ID, &mut id);
        let vault_id = id.iter().map(|b| format!("{b:02x}")).collect();

        VaultKeys {
            recipient: identity.to_public(),
            identity,
            metadata,
            vault_id,
        }
    }
}

/// The 24 words of the recovery kit. Wiped from memory when dropped, and never printed by `{:?}`.
pub struct RecoveryPhrase(Zeroizing<Vec<String>>);

impl fmt::Debug for RecoveryPhrase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("RecoveryPhrase(<hidden>)")
    }
}

impl RecoveryPhrase {
    pub fn words(&self) -> &[String] {
        &self.0
    }

    /// The words as one line, for typing or printing.
    pub fn to_text(&self) -> Zeroizing<String> {
        Zeroizing::new(self.0.join(" "))
    }

    /// `count` different word positions (0-based, in order) to ask back before a folder becomes private.
    pub fn quiz(&self, count: usize) -> Vec<usize> {
        let mut positions =
            sample(&mut rand::rng(), self.0.len(), count.min(self.0.len())).into_vec();
        positions.sort_unstable();
        positions
    }

    /// True when every answer names a real position and matches its word (case and spaces don't matter).
    pub fn confirms(&self, answers: &[(usize, &str)]) -> bool {
        !answers.is_empty()
            && answers.iter().all(|(i, word)| {
                self.0
                    .get(*i)
                    .is_some_and(|w| w.eq_ignore_ascii_case(word.trim()))
            })
    }
}

/// A file's real checksum and size, as kept in `sealedMeta`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FileMeta {
    pub md5: [u8; 16],
    pub size: u64,
}

impl FileMeta {
    /// The checksum as Drive and the engine write it: 32 lowercase hex digits.
    pub fn md5_hex(&self) -> String {
        self.md5.iter().map(|b| format!("{b:02x}")).collect()
    }

    pub fn from_md5_hex(md5_hex: &str, size: u64) -> Option<FileMeta> {
        if md5_hex.len() != 32 {
            return None;
        }
        let mut md5 = [0u8; 16];
        for (i, byte) in md5.iter_mut().enumerate() {
            *byte = u8::from_str_radix(md5_hex.get(2 * i..2 * i + 2)?, 16).ok()?;
        }
        Some(FileMeta { md5, size })
    }
}

/// The keys of the account's private folders, derived from its master secret.
///
/// Format v1 uses age's classic X25519 recipient, which age 0.13 marks deprecated in favour of its
/// post-quantum one. It stays for v1 on purpose: the spec, the test vectors and the phone's implementation all
/// depend on it. A post-quantum recipient is a candidate for a format v2.
#[allow(deprecated)]
pub struct VaultKeys {
    identity: age::x25519::Identity,
    recipient: age::x25519::Recipient,
    metadata: Zeroizing<[u8; 32]>,
    vault_id: String,
}

impl fmt::Debug for VaultKeys {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "VaultKeys({})", self.vault_id)
    }
}

impl VaultKeys {
    /// 32 hex digits naming this key, stored on each private folder (it reveals nothing about the key).
    pub fn vault_id(&self) -> &str {
        &self.vault_id
    }

    /// The age recipient (`age1…`) files are encrypted to.
    pub fn public_key(&self) -> String {
        self.recipient.to_string()
    }

    /// The age identity (`AGE-SECRET-KEY-1…`), for opening files with the standard `age` tool. Secret.
    pub fn age_identity(&self) -> Zeroizing<String> {
        Zeroizing::new(self.identity.to_string().expose_secret().to_string())
    }

    /// Encrypts `input` into `output` as an age v1 file. Returns the bytes written.
    pub fn encrypt(&self, input: &mut dyn Read, output: &mut dyn Write) -> Result<u64, VaultError> {
        let recipient: &dyn age::Recipient = &self.recipient;
        let encryptor = age::Encryptor::with_recipients(std::iter::once(recipient))
            .map_err(|e| VaultError::Io(format!("can't start encrypting: {e}")))?;
        let mut counted = Counter {
            inner: output,
            written: 0,
        };
        let mut writer = encryptor
            .wrap_output(&mut counted)
            .map_err(|e| VaultError::Io(format!("can't write: {e}")))?;
        copy(input, &mut writer, |e| {
            VaultError::Io(format!("can't read the file: {e}"))
        })?;
        writer
            .finish()
            .map_err(|e| VaultError::Io(format!("can't write: {e}")))?;
        Ok(counted.written)
    }

    /// Decrypts an age v1 file. Fails on the wrong key and on any changed or missing byte; a failure can come
    /// after part of the output was written, so the caller must discard the output then.
    pub fn decrypt(&self, input: &mut dyn Read, output: &mut dyn Write) -> Result<u64, VaultError> {
        let identity: &dyn age::Identity = &self.identity;
        let decryptor = age::Decryptor::new(input)
            .map_err(|e| VaultError::CantDecrypt(format!("not an encrypted file ({e})")))?;
        let mut reader = decryptor
            .decrypt(std::iter::once(identity))
            .map_err(|e| VaultError::CantDecrypt(e.to_string()))?;
        let mut written = 0u64;
        let mut buf = Zeroizing::new(vec![0u8; 64 * 1024]);
        loop {
            let n = match reader.read(&mut buf) {
                Ok(0) => return Ok(written),
                Ok(n) => n,
                Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                Err(e) => return Err(VaultError::CantDecrypt(format!("damaged or changed ({e})"))),
            };
            output
                .write_all(&buf[..n])
                .map_err(|e| VaultError::Io(format!("can't write: {e}")))?;
            written += n as u64;
        }
    }

    /// `sealedMeta`: the checksum and size, encrypted with a fresh random nonce.
    pub fn seal_meta(&self, meta: FileMeta) -> String {
        let mut plain = Zeroizing::new([0u8; META_PLAIN_LEN]);
        plain[..16].copy_from_slice(&meta.md5);
        plain[16..].copy_from_slice(&meta.size.to_be_bytes());
        let mut nonce = [0u8; NONCE_LEN];
        os_random(&mut nonce);
        let sealed = self
            .cipher()
            .encrypt(
                &XNonce::try_from(&nonce[..]).expect("24 bytes"),
                Payload {
                    msg: &plain[..],
                    aad: META_AAD,
                },
            )
            .expect("encrypting 24 bytes can't fail");
        let mut out = nonce.to_vec();
        out.extend_from_slice(&sealed);
        URL_SAFE_NO_PAD.encode(out)
    }

    /// Opens `sealedMeta`. Fails on the wrong key, a changed value or anything that isn't one.
    pub fn open_meta(&self, sealed: &str) -> Result<FileMeta, VaultError> {
        let bad = |why: &str| VaultError::CantDecrypt(format!("file details {why}"));
        let bytes = URL_SAFE_NO_PAD
            .decode(sealed.trim())
            .map_err(|_| bad("aren't readable"))?;
        if bytes.len() != NONCE_LEN + META_PLAIN_LEN + 16 {
            return Err(bad("have the wrong length"));
        }
        let (nonce, ciphertext) = bytes.split_at(NONCE_LEN);
        let plain = Zeroizing::new(
            self.cipher()
                .decrypt(
                    &XNonce::try_from(nonce).expect("24 bytes"),
                    Payload {
                        msg: ciphertext,
                        aad: META_AAD,
                    },
                )
                .map_err(|_| bad("don't match this key, or were changed"))?,
        );
        let mut md5 = [0u8; 16];
        md5.copy_from_slice(&plain[..16]);
        let size = u64::from_be_bytes(plain[16..].try_into().expect("8 bytes"));
        Ok(FileMeta { md5, size })
    }

    fn cipher(&self) -> XChaCha20Poly1305 {
        XChaCha20Poly1305::new_from_slice(&self.metadata[..]).expect("a 32-byte key")
    }
}

/// Bytes straight from the operating system's random number generator.
fn os_random(buf: &mut [u8]) {
    rand::rngs::SysRng
        .try_fill_bytes(buf)
        .expect("the operating system's random number generator works");
}

/// Counts what goes through to the inner writer.
struct Counter<'a> {
    inner: &'a mut dyn Write,
    written: u64,
}

impl Write for Counter<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let n = self.inner.write(buf)?;
        self.written += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

/// Copies `input` to `output`, telling read errors (`on_read`) from write errors.
fn copy(
    input: &mut dyn Read,
    output: &mut dyn Write,
    on_read: impl Fn(std::io::Error) -> VaultError,
) -> Result<(), VaultError> {
    let mut buf = Zeroizing::new(vec![0u8; 64 * 1024]);
    loop {
        let n = match input.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => n,
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(on_read(e)),
        };
        output
            .write_all(&buf[..n])
            .map_err(|e| VaultError::Io(format!("can't write: {e}")))?;
    }
}
