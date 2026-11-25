//! The private-folder format: the recovery phrase, key derivation, file and `sealedMeta` encryption, and the
//! shared test vectors (tests/vectors.json) every implementation must pass.
use std::io::Cursor;

use drivesync_vault::*;

fn fixed_secret() -> MasterSecret {
    let mut bytes = [0u8; 32];
    for (i, b) in bytes.iter_mut().enumerate() {
        *b = i as u8;
    }
    MasterSecret::from_bytes(bytes)
}

/// Deterministic, not very compressible test data.
fn data(len: usize) -> Vec<u8> {
    let mut x: u32 = 0x9E37_79B9;
    (0..len)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            x as u8
        })
        .collect()
}

fn encrypt(keys: &VaultKeys, plain: &[u8]) -> Vec<u8> {
    let mut out = vec![];
    let written = keys.encrypt(&mut Cursor::new(plain), &mut out).unwrap();
    assert_eq!(written, out.len() as u64);
    out
}

fn decrypt(keys: &VaultKeys, sealed: &[u8]) -> Result<Vec<u8>, VaultError> {
    let mut out = vec![];
    keys.decrypt(&mut Cursor::new(sealed), &mut out)?;
    Ok(out)
}

#[test]
fn the_phrase_round_trips_and_ignores_case_and_spacing() {
    let secret = MasterSecret::generate();
    let phrase = secret.phrase();
    assert_eq!(phrase.words().len(), PHRASE_WORDS);
    let messy = format!(
        "  {}  ",
        phrase.to_text().to_uppercase().replace(' ', "   ")
    );
    let back = MasterSecret::from_phrase(&messy).unwrap();
    assert_eq!(back.keys().vault_id(), secret.keys().vault_id());
}

#[test]
fn a_wrong_phrase_is_refused_with_a_reason() {
    let words: Vec<String> = fixed_secret().phrase().words().to_vec();

    let short = words[..12].join(" ");
    assert!(
        matches!(MasterSecret::from_phrase(&short), Err(VaultError::BadPhrase(m)) if m.contains("12 words"))
    );

    let mut unknown = words.clone();
    unknown[4] = "drivesync".into();
    assert!(
        matches!(MasterSecret::from_phrase(&unknown.join(" ")), Err(VaultError::BadPhrase(m)) if m.contains("word 5"))
    );

    // Two words swapped: every word is real, the checksum catches it.
    let mut swapped = words.clone();
    swapped.swap(0, 1);
    if swapped != words {
        assert!(matches!(
            MasterSecret::from_phrase(&swapped.join(" ")),
            Err(VaultError::BadPhrase(_))
        ));
    }
}

#[test]
fn the_recovery_kit_quiz_needs_the_right_words() {
    let phrase = fixed_secret().phrase();
    let quiz = phrase.quiz(3);
    assert_eq!(quiz.len(), 3);
    assert!(quiz.windows(2).all(|w| w[0] < w[1]), "distinct, in order");
    let right: Vec<(usize, String)> = quiz
        .iter()
        .map(|&i| (i, format!(" {} ", phrase.words()[i].to_uppercase())))
        .collect();
    let answers: Vec<(usize, &str)> = right.iter().map(|(i, w)| (*i, w.as_str())).collect();
    assert!(phrase.confirms(&answers));

    let mut wrong = answers.clone();
    wrong[1].1 = "nope";
    assert!(!phrase.confirms(&wrong));
    assert!(!phrase.confirms(&[]), "no answers confirm nothing");
    assert!(!phrase.confirms(&[(24, "abandon")]), "no such position");
}

#[test]
fn files_round_trip_at_every_chunk_boundary() {
    let keys = MasterSecret::generate().keys();
    for len in [0, 1, 65_535, 65_536, 65_537, 200_000] {
        let plain = data(len);
        let sealed = encrypt(&keys, &plain);
        assert!(
            sealed.len() > plain.len(),
            "the format adds a header and tags"
        );
        assert_eq!(decrypt(&keys, &sealed).unwrap(), plain, "length {len}");
        if len >= 64 {
            assert!(
                !sealed.windows(64).any(|w| w == &plain[..64]),
                "no plaintext in the output"
            );
        }
    }
}

#[test]
fn the_wrong_key_or_any_changed_byte_fails() {
    let keys = MasterSecret::generate().keys();
    let plain = data(150_000);
    let sealed = encrypt(&keys, &plain);

    let other = MasterSecret::generate().keys();
    assert!(matches!(
        decrypt(&other, &sealed),
        Err(VaultError::CantDecrypt(_))
    ));

    for at in [10, sealed.len() / 2, sealed.len() - 1] {
        let mut changed = sealed.clone();
        changed[at] ^= 0x01;
        assert!(
            matches!(decrypt(&keys, &changed), Err(VaultError::CantDecrypt(_))),
            "byte {at}"
        );
    }
    let cut = &sealed[..sealed.len() - 100];
    assert!(
        matches!(decrypt(&keys, cut), Err(VaultError::CantDecrypt(_))),
        "truncated"
    );
    assert!(
        matches!(decrypt(&keys, b"hello"), Err(VaultError::CantDecrypt(_))),
        "not encrypted"
    );
}

#[test]
fn files_open_with_the_exported_age_identity() {
    let keys = MasterSecret::generate().keys();
    let identity = keys.age_identity();
    assert!(identity.starts_with("AGE-SECRET-KEY-1"));
    assert!(keys.public_key().starts_with("age1"));
    let sealed = encrypt(&keys, b"open me anywhere");
    let parsed: age::x25519::Identity = identity.parse().unwrap();
    let decryptor = age::Decryptor::new(&sealed[..]).unwrap();
    let mut reader = decryptor
        .decrypt(std::iter::once(&parsed as &dyn age::Identity))
        .unwrap();
    let mut out = vec![];
    std::io::Read::read_to_end(&mut reader, &mut out).unwrap();
    assert_eq!(out, b"open me anywhere");
}

#[test]
fn sealed_meta_round_trips_fits_drive_and_rejects_tampering() {
    let keys = MasterSecret::generate().keys();
    let meta =
        FileMeta::from_md5_hex("0123456789abcdef0123456789abcdef", 1_234_567_890_123).unwrap();
    assert_eq!(meta.md5_hex(), "0123456789abcdef0123456789abcdef");
    let sealed = keys.seal_meta(meta);
    assert_eq!(sealed.len(), 86);
    assert!(
        KEY_SEALED_META.len() + sealed.len() <= 124,
        "Drive's limit for one appProperty"
    );
    assert_ne!(keys.seal_meta(meta), sealed, "a fresh nonce every time");
    assert_eq!(keys.open_meta(&sealed).unwrap(), meta);

    let other = MasterSecret::generate().keys();
    assert!(matches!(
        other.open_meta(&sealed),
        Err(VaultError::CantDecrypt(_))
    ));
    let mut changed = sealed.clone().into_bytes();
    changed[40] = if changed[40] == b'A' { b'B' } else { b'A' };
    assert!(
        keys.open_meta(&String::from_utf8(changed).unwrap())
            .is_err()
    );
    assert!(keys.open_meta("not base64 !").is_err());
    assert!(keys.open_meta(&sealed[..80]).is_err());
    assert_eq!(FileMeta::from_md5_hex("zz", 1), None);
}

#[test]
fn keys_differ_per_secret_and_secrets_never_print() {
    let a = MasterSecret::generate();
    let b = MasterSecret::generate();
    assert_ne!(a.keys().vault_id(), b.keys().vault_id());
    assert_eq!(a.keys().vault_id().len(), 32);
    assert_eq!(format!("{a:?}"), "MasterSecret(<hidden>)");
    assert_eq!(format!("{:?}", a.phrase()), "RecoveryPhrase(<hidden>)");
    let stored = a.to_storage();
    assert_eq!(
        MasterSecret::from_storage(&stored)
            .unwrap()
            .keys()
            .vault_id(),
        a.keys().vault_id()
    );
    assert!(MasterSecret::from_storage("short").is_err());
}

// ---- Shared test vectors ----

const VECTORS: &str = "tests/vectors.json";
const VECTOR_PLAINTEXT: &str = "Drive Sync private folder test vector\n";

/// Writes tests/vectors.json (run once with DRIVESYNC_WRITE_VECTORS=1; the file is then frozen).
fn write_vectors() {
    use base64::Engine;
    let secret = fixed_secret();
    let keys = secret.keys();
    let meta = FileMeta::from_md5_hex("9e107d9d372bb6826bd81d3542a419d6", 43).unwrap();
    let json = serde_json::json!({
        "about": "Private folders, format v1 (docs/PRIVATE-FOLDERS.md). Every implementation must reproduce the phrase, public key and vault id, open sealed_meta and decrypt age_file.",
        "master_secret_hex": "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f",
        "phrase": secret.phrase().to_text().as_str(),
        "age_public_key": keys.public_key(),
        "vault_id": keys.vault_id(),
        "sealed_meta": {
            "value": keys.seal_meta(meta),
            "md5_hex": meta.md5_hex(),
            "size": meta.size,
        },
        "age_file": {
            "base64": base64::engine::general_purpose::STANDARD.encode(encrypt(&keys, VECTOR_PLAINTEXT.as_bytes())),
            "plaintext": VECTOR_PLAINTEXT,
        },
    });
    std::fs::write(VECTORS, serde_json::to_string_pretty(&json).unwrap() + "\n").unwrap();
}

#[test]
fn the_shared_test_vectors_pass() {
    use base64::Engine;
    if std::env::var_os("DRIVESYNC_WRITE_VECTORS").is_some() {
        write_vectors();
    }
    let v: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(VECTORS).unwrap()).unwrap();
    let secret = fixed_secret();
    let hex: String = (0u8..32).map(|b| format!("{b:02x}")).collect();
    assert_eq!(v["master_secret_hex"], hex);

    // The phrase both ways.
    assert_eq!(secret.phrase().to_text().as_str(), v["phrase"]);
    let from_phrase = MasterSecret::from_phrase(v["phrase"].as_str().unwrap()).unwrap();
    let keys = from_phrase.keys();
    assert_eq!(keys.public_key(), v["age_public_key"]);
    assert_eq!(keys.vault_id(), v["vault_id"]);

    let meta = keys
        .open_meta(v["sealed_meta"]["value"].as_str().unwrap())
        .unwrap();
    assert_eq!(meta.md5_hex(), v["sealed_meta"]["md5_hex"]);
    assert_eq!(meta.size, v["sealed_meta"]["size"].as_u64().unwrap());

    let file = base64::engine::general_purpose::STANDARD
        .decode(v["age_file"]["base64"].as_str().unwrap())
        .unwrap();
    assert_eq!(
        decrypt(&keys, &file).unwrap(),
        v["age_file"]["plaintext"].as_str().unwrap().as_bytes()
    );
}
