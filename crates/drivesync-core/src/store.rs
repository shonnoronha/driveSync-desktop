//! The three stores one pair syncs through. They are synchronous on purpose: the engine runs a whole pair on
//! one worker thread, which keeps the engine free of any async runtime and makes streaming simple.
//! Paths are relative to the pair root. Implementations: the Drive client, the local file system and SQLite.

use std::fmt;
use std::io::{Read, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::model::{BaseEntry, BaseSnapshot, LocalEntry, RelPath, RemoteEntry, Snapshot};

/// How the app reaches Drive. v1 ships only [`AccessMode::AppFolder`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum AccessMode {
    /// `drive.file` scope; every pair lives inside the app-created "Drive Sync" root.
    #[default]
    AppFolder,
    /// Future Advanced mode: full `drive` scope, any existing folder, user's own OAuth client.
    FullDrive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StoreErrorKind {
    /// The run was cancelled (quit, sleep, pause). Never isolated per file: it stops the run.
    Cancelled,
    /// Sign-in is missing, revoked or needs consent: pause the pairs and ask the user (FR-A4).
    AuthRequired,
    /// Drive is full: stop uploads and tell the user.
    QuotaExceeded,
    /// Anything else: network, server, file system.
    Io,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoreError {
    pub kind: StoreErrorKind,
    pub message: String,
}

impl StoreError {
    pub fn io(message: impl Into<String>) -> Self {
        StoreError {
            kind: StoreErrorKind::Io,
            message: message.into(),
        }
    }

    pub fn cancelled() -> Self {
        StoreError {
            kind: StoreErrorKind::Cancelled,
            message: "sync cancelled".into(),
        }
    }

    pub fn auth(message: impl Into<String>) -> Self {
        StoreError {
            kind: StoreErrorKind::AuthRequired,
            message: message.into(),
        }
    }

    pub fn quota(message: impl Into<String>) -> Self {
        StoreError {
            kind: StoreErrorKind::QuotaExceeded,
            message: message.into(),
        }
    }

    pub fn is_cancelled(&self) -> bool {
        self.kind == StoreErrorKind::Cancelled
    }
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for StoreError {}

impl From<std::io::Error> for StoreError {
    fn from(e: std::io::Error) -> Self {
        // A cancelled transfer surfaces from inside a stream as an io::Error wrapping a StoreError.
        if let Some(inner) = e.get_ref().and_then(|i| i.downcast_ref::<StoreError>()) {
            return inner.clone();
        }
        StoreError::io(e.to_string())
    }
}

impl From<StoreError> for std::io::Error {
    fn from(e: StoreError) -> Self {
        std::io::Error::other(e)
    }
}

pub type StoreResult<T> = Result<T, StoreError>;

/// The Drive side of ONE pair, rooted at the pair's Drive folder. The engine talks to Drive only through this
/// trait, so Full Drive mode or another provider needs a new implementation, not a new engine.
pub trait RemoteStore: Send + Sync {
    fn access_mode(&self) -> AccessMode;

    /// Full listing of the pair's tree, or `Unavailable` if the pair folder is missing/trashed.
    fn scan(&self) -> StoreResult<Snapshot<RemoteEntry>>;

    /// Current state of one file, or `None` if it no longer exists or is trashed.
    fn stat(&self, file_id: &str) -> StoreResult<Option<RemoteEntry>>;

    /// Non-trashed entries currently at `path` (Drive allows several).
    fn lookup(&self, path: &RelPath) -> StoreResult<Vec<RemoteEntry>>;

    /// Creates a folder at `path`; the parent must exist.
    fn create_folder(&self, path: &RelPath) -> StoreResult<RemoteEntry>;

    /// Uploads `content` to `path`, overwriting `replaces_file_id` or creating a new file when it is `None`.
    /// `verify_before_commit` runs after all bytes are read and before the upload is finalized; returning false
    /// abandons the upload and this returns `None` (rule 5).
    fn upload(
        &self,
        path: &RelPath,
        replaces_file_id: Option<&str>,
        modified_time: i64,
        content: &mut dyn Read,
        verify_before_commit: &mut dyn FnMut() -> StoreResult<bool>,
    ) -> StoreResult<Option<RemoteEntry>>;

    fn download(&self, file_id: &str, sink: &mut dyn Write) -> StoreResult<()>;

    /// Renames and/or re-parents a file or folder.
    fn move_to(&self, file_id: &str, to: &RelPath) -> StoreResult<RemoteEntry>;

    /// Moves to Drive trash. Never a permanent delete (rule 10).
    fn trash(&self, file_id: &str) -> StoreResult<()>;
}

/// The computer side of ONE pair.
pub trait LocalStore: Send + Sync {
    /// Full listing, or `Unavailable` when the folder can't be read (unmounted, permission lost, removed).
    fn scan(&self) -> StoreResult<Snapshot<LocalEntry>>;

    fn stat(&self, path: &RelPath) -> StoreResult<Option<LocalEntry>>;

    fn md5(&self, path: &RelPath) -> StoreResult<String>;

    fn open(&self, path: &RelPath) -> StoreResult<Box<dyn Read + Send>>;

    /// Streams into a hidden temp file (see [`crate::plan::temp_path_for`]) and returns its state.
    fn write_temp(
        &self,
        temp: &RelPath,
        write: &mut dyn FnMut(&mut dyn Write) -> StoreResult<()>,
    ) -> StoreResult<LocalEntry>;

    /// Renames a verified temp file to `target`. If `target` exists it is moved to the recycle folder first when
    /// `recycle_existing` is true, otherwise replaced.
    fn commit_temp(
        &self,
        temp: &RelPath,
        target: &RelPath,
        recycle_existing: bool,
    ) -> StoreResult<LocalEntry>;

    fn delete_temp(&self, temp: &RelPath) -> StoreResult<()>;

    /// Idempotent: returns the existing folder if it is already there.
    fn create_folder(&self, path: &RelPath) -> StoreResult<LocalEntry>;

    fn move_to(&self, from: &RelPath, to: &RelPath) -> StoreResult<LocalEntry>;

    /// Moves a file or folder into the pair's recycle folder. Never a permanent delete (rule 10).
    fn recycle(&self, path: &RelPath) -> StoreResult<()>;
}

/// Persistent base snapshot of ONE pair.
pub trait BaseStore: Send + Sync {
    /// `None` until the first commit: "no base", so the planner merges and never deletes (rule 7).
    fn load(&self) -> StoreResult<Option<BaseSnapshot>>;

    /// Applies `updates` atomically and marks the base as existing. The executor calls it right after each
    /// completed action, so the base always matches what was transferred (echo suppression, rule 2).
    fn commit(&self, updates: &[BaseUpdate]) -> StoreResult<()>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BaseUpdate {
    Put(BaseEntry),
    Remove(RelPath),
}

/// Shared "stop now" flag for one run: quit, sleep, pause. Stores check it inside long transfers and backoffs.
#[derive(Debug, Clone, Default)]
pub struct CancelFlag(Arc<AtomicBool>);

impl CancelFlag {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn reset(&self) {
        self.0.store(false, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    /// `Err(cancelled)` once the flag is set.
    pub fn check(&self) -> StoreResult<()> {
        if self.is_cancelled() {
            Err(StoreError::cancelled())
        } else {
            Ok(())
        }
    }
}
