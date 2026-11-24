//! Where the refresh token lives: the OS keyring (Secret Service on Linux, Keychain on macOS, Credential Manager
//! on Windows). Only the refresh token is stored.

use std::sync::Mutex;

use drivesync_core::{StoreError, StoreResult};

pub trait TokenStore: Send + Sync {
    fn load(&self) -> StoreResult<Option<String>>;
    fn save(&self, refresh_token: &str) -> StoreResult<()>;
    fn delete(&self) -> StoreResult<()>;
}

pub const SERVICE: &str = "Drive Sync";
pub const ACCOUNT: &str = "google-refresh-token";

/// The OS keyring.
pub struct KeyringStore {
    service: String,
    account: String,
}

impl KeyringStore {
    pub fn new() -> Self {
        KeyringStore {
            service: SERVICE.into(),
            account: ACCOUNT.into(),
        }
    }

    /// A separate entry, e.g. for a development build.
    pub fn named(service: &str, account: &str) -> Self {
        KeyringStore {
            service: service.into(),
            account: account.into(),
        }
    }

    fn entry(&self) -> StoreResult<keyring::Entry> {
        keyring::Entry::new(&self.service, &self.account).map_err(keyring_error)
    }
}

impl Default for KeyringStore {
    fn default() -> Self {
        Self::new()
    }
}

fn keyring_error(e: keyring::Error) -> StoreError {
    match e {
        keyring::Error::PlatformFailure(_) | keyring::Error::NoStorageAccess(_) => {
            StoreError::auth(format!(
                "The system keyring is not available ({e}). Drive Sync keeps your sign-in only in the keyring; on Linux, install and unlock GNOME Keyring, KWallet or KeePassXC."
            ))
        }
        other => StoreError::io(format!("keyring: {other}")),
    }
}

impl TokenStore for KeyringStore {
    fn load(&self) -> StoreResult<Option<String>> {
        match self.entry()?.get_password() {
            Ok(t) => Ok(Some(t)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(keyring_error(e)),
        }
    }

    fn save(&self, refresh_token: &str) -> StoreResult<()> {
        self.entry()?
            .set_password(refresh_token)
            .map_err(keyring_error)
    }

    fn delete(&self) -> StoreResult<()> {
        match self.entry()?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(keyring_error(e)),
        }
    }
}

/// In memory only, for tests.
#[derive(Default)]
pub struct MemoryStore(Mutex<Option<String>>);

impl TokenStore for MemoryStore {
    fn load(&self) -> StoreResult<Option<String>> {
        Ok(self.0.lock().unwrap().clone())
    }

    fn save(&self, refresh_token: &str) -> StoreResult<()> {
        *self.0.lock().unwrap() = Some(refresh_token.into());
        Ok(())
    }

    fn delete(&self) -> StoreResult<()> {
        *self.0.lock().unwrap() = None;
        Ok(())
    }
}
