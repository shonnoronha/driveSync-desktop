# Private folders: format v1 (draft)

*Status: draft for the desktop preview. Once the Android app adopts it, this spec and its test vectors move to
the shared conformance suite in the Android repo, which then becomes the reference.*

A private folder syncs like any other pair, but Google Drive only ever stores its files encrypted. The sync
engine is unchanged: encryption is a layer between the engine and Drive, so every engine rule (PRD 3.9) and
every engine test applies to private folders too.

## 1. What it protects

| | Private folder |
| --- | --- |
| File contents | Encrypted |
| Each file's checksum and exact size | Encrypted |
| File and folder names, folder layout | **Readable** (by design: Drive's search and file list stay useful) |
| Approximate sizes (encrypted size = size + a small overhead), times, number of files | Visible |

It protects against anyone who can read the Google account's Drive (including Google). It does not protect a
device that is itself compromised, or someone who has the recovery phrase.

## 2. Keys

- **One key per Google account**, created with the first private folder: a 32-byte **master secret** from the
  operating system's random number generator.
- **Recovery phrase:** the master secret written as 24 words of the BIP39 English word list (256 bits plus an
  8-bit checksum). Saving it is **mandatory**: a folder can only become private after the user has typed back
  three of its words, picked at random.
- **Derived keys**, each with HKDF-SHA256 (salt: the 10 bytes `drive-sync`, input: the master secret):

  | `info` | Length | Use |
  | --- | --- | --- |
  | `drive-sync/v1/age-x25519` | 32 bytes | The X25519 secret of the account's age identity (`AGE-SECRET-KEY-1…`, Bech32) |
  | `drive-sync/v1/metadata` | 32 bytes | XChaCha20-Poly1305 key for `sealedMeta` |
  | `drive-sync/v1/vault-id` | 16 bytes | The vault id, written as 32 lowercase hex digits |

- **Storage:** the OS keyring on the computer, the Android Keystore on the phone, one entry per Google account
  id. The phrase itself is never stored, never logged and never sent anywhere.

## 3. Drive tags (`appProperties`)

| On | Key | Value |
| --- | --- | --- |
| The private pair folder | `role` | `privatePair` (not `pair`: app versions without private folders never list it) |
| | `pairId` | The pair's UUID, as for plain pairs |
| | `vaultId` | The vault id (section 2), so a device knows which key opens the folder |
| Every file in it | `encryption` | `age-v1` |
| | `sealedMeta` | See section 5 |

Subfolders inside a private folder carry no extra tags: they hold nothing to encrypt.

## 4. File contents

- The [age](https://age-encryption.org/v1) v1 format, binary (not armored), with one X25519 recipient: the
  account's age public key (`age1…`).
- Uploaded with the MIME type `application/octet-stream`, so Drive doesn't try to preview them.
- Drive's own `md5Checksum` and `size` describe the encrypted bytes. The engine uses the values in
  `sealedMeta` instead, so comparing and verifying work on the real content.
- **No lock-in:** with the identity exported (`AGE-SECRET-KEY-1…`), any file opens with the standard `age`
  tool: `age -d -i identity.txt file`.

## 5. `sealedMeta`

- Plaintext (24 bytes): the MD5 of the file's real content (16 bytes), then its size in bytes (unsigned
  64-bit, big-endian).
- Encrypted with XChaCha20-Poly1305: the metadata key, a random 24-byte nonce, and the associated data
  `drive-sync/v1/sealed-meta`.
- Stored as unpadded base64url of nonce ‖ ciphertext ‖ tag (64 bytes, 86 characters; with the key name, 96
  bytes, inside Drive's 124-byte limit for one property).
- Not bound to a particular Drive file: a value copied onto another file is caught when that file is
  downloaded, because its decrypted content won't match the checksum.

## 6. Rules (on top of PRD 3.9)

1. **Never plaintext in a private folder.** Every upload is encrypted first. A file in a private folder
   without `encryption=age-v1` is skipped and reported ("not encrypted"); it is never downloaded and never
   deleted.
2. **No key, or the wrong key** (`vaultId` differs): the folder pauses and asks for the recovery phrase. Nothing
   is deleted on either side.
3. **A file that fails to decrypt** (tampered or damaged): skipped and reported; nothing is written to the
   folder (the temp file is removed).
4. **Downloads** decrypt into the hidden temp file (`.name.drivesync-part`), then size and MD5 are checked
   against `sealedMeta` before the atomic rename (rule 6 of PRD 3.9).
5. **Uploads** encrypt the local file to a temporary file first (deleted automatically), so a resumed upload
   sends the same bytes. The local file is checked again before the upload completes (rule 5 of PRD 3.9).
6. Conflict-copy names, the temp suffix, the recycle folder and the ignore rules are unchanged.
7. In v1 an existing folder can't be switched to private, and a private folder can't be switched back.

## 7. Adding a private folder on another device

- **Desktop preview:** type the 24-word recovery phrase.
- **Later, with the phone:** the computer shows a QR code with a one-time public key; the phone answers through
  a small file in the Drive Sync folder; the computer sends the master secret encrypted to the phone's key.
  Taking the key would need both the QR code and access to the Google account.

## 8. Test vectors

`crates/drivesync-vault/tests/vectors.json` starts from a fixed master secret and lists its phrase, age
public key and vault id, a `sealedMeta` that opens to known values, and an age file that decrypts to known
bytes. Every implementation must pass them.

## 9. In the app

Private folders are labelled **"Preview, not independently audited"** until the format has had an outside
review.
