//! Private folders (docs/PRIVATE-FOLDERS.md): the codec that sits between a private pair's Drive store and Drive.
//! Contents are stored as age files to the account's key, each with its real checksum and size sealed in its
//! `sealedMeta` property; the engine above sees only real contents.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::sync::Arc;

use drivesync_core::{StoreError, StoreResult};
use drivesync_drive::ContentCodec;
use drivesync_vault::{
    ENCRYPTED_MIME_TYPE, ENCRYPTION_AGE_V1, FileMeta, KEY_ENCRYPTION, KEY_SEALED_META, VaultError,
    VaultKeys,
};
use md5::{Digest, Md5};

pub struct VaultCodec {
    keys: Arc<VaultKeys>,
}

impl VaultCodec {
    pub fn new(keys: Arc<VaultKeys>) -> Self {
        VaultCodec { keys }
    }
}

fn vault_err(e: VaultError) -> StoreError {
    match e {
        VaultError::CantDecrypt(m) => StoreError::io(format!(
            "this file can't be decrypted ({m}); it was left in Drive untouched"
        )),
        other => StoreError::io(other.to_string()),
    }
}

/// Counts and hashes what is read through it: the real checksum and size of what gets encrypted.
struct Hashing<'a> {
    inner: &'a mut dyn Read,
    md5: Md5,
    size: u64,
}

impl Read for Hashing<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.md5.update(&buf[..n]);
        self.size += n as u64;
        Ok(n)
    }
}

impl ContentCodec for VaultCodec {
    fn real_content(&self, props: &BTreeMap<String, String>) -> Option<(String, i64)> {
        if props.get(KEY_ENCRYPTION).map(String::as_str) != Some(ENCRYPTION_AGE_V1) {
            return None;
        }
        let meta = self.keys.open_meta(props.get(KEY_SEALED_META)?).ok()?;
        Some((meta.md5_hex(), i64::try_from(meta.size).ok()?))
    }

    fn encode(
        &self,
        content: &mut dyn Read,
        out: &mut dyn Write,
    ) -> StoreResult<BTreeMap<String, String>> {
        let mut hashing = Hashing {
            inner: content,
            md5: Md5::new(),
            size: 0,
        };
        self.keys.encrypt(&mut hashing, out).map_err(vault_err)?;
        let meta = FileMeta {
            md5: hashing.md5.finalize().into(),
            size: hashing.size,
        };
        Ok(BTreeMap::from([
            (KEY_ENCRYPTION.to_string(), ENCRYPTION_AGE_V1.to_string()),
            (KEY_SEALED_META.to_string(), self.keys.seal_meta(meta)),
        ]))
    }

    fn decode(&self, stored: &mut dyn Read, out: &mut dyn Write) -> StoreResult<()> {
        self.keys
            .decrypt(stored, out)
            .map(|_| ())
            .map_err(vault_err)
    }

    fn mime_type(&self) -> &str {
        ENCRYPTED_MIME_TYPE
    }
}

/// What a private folder syncs through while this computer doesn't have its key: every scan reports the Drive
/// side unavailable, so the engine pauses the folder (rule 1) and nothing is deleted on either side.
pub struct LockedRemote {
    pub reason: String,
}

/// The folder's pause message; the window offers "Enter recovery phrase" when it sees it.
pub const NEEDS_PHRASE: &str = "This private folder needs your recovery phrase on this computer.";

impl drivesync_core::RemoteStore for LockedRemote {
    fn access_mode(&self) -> drivesync_core::AccessMode {
        drivesync_core::AccessMode::AppFolder
    }

    fn scan(&self) -> StoreResult<drivesync_core::Snapshot<drivesync_core::RemoteEntry>> {
        Ok(drivesync_core::Snapshot::Unavailable(self.reason.clone()))
    }

    fn stat(&self, _: &str) -> StoreResult<Option<drivesync_core::RemoteEntry>> {
        Err(self.locked())
    }

    fn lookup(&self, _: &drivesync_core::RelPath) -> StoreResult<Vec<drivesync_core::RemoteEntry>> {
        Err(self.locked())
    }

    fn create_folder(
        &self,
        _: &drivesync_core::RelPath,
    ) -> StoreResult<drivesync_core::RemoteEntry> {
        Err(self.locked())
    }

    fn upload(
        &self,
        _: &drivesync_core::RelPath,
        _: Option<&str>,
        _: i64,
        _: &mut dyn Read,
        _: &mut dyn FnMut() -> StoreResult<bool>,
    ) -> StoreResult<Option<drivesync_core::RemoteEntry>> {
        Err(self.locked())
    }

    fn download(&self, _: &str, _: &mut dyn Write) -> StoreResult<()> {
        Err(self.locked())
    }

    fn move_to(
        &self,
        _: &str,
        _: &drivesync_core::RelPath,
    ) -> StoreResult<drivesync_core::RemoteEntry> {
        Err(self.locked())
    }

    fn trash(&self, _: &str) -> StoreResult<()> {
        Err(self.locked())
    }
}

impl LockedRemote {
    fn locked(&self) -> StoreError {
        StoreError::io(self.reason.clone())
    }
}
