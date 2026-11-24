//! Data the planner works on: paths, the three kinds of entries, snapshots and per-pair settings.
//! A direct port of the phone engine's `model` package; field meanings and defaults are identical.

use std::cmp::Ordering;
use std::fmt;

/// A normalized path relative to a pair's root, e.g. `Notes/2026/todo.md`.
///
/// Segments are separated by `/`; empty, `.` and `..` segments are rejected. The pair root itself is not a
/// `RelPath`. Ordering compares UTF-16 code units, exactly like the phone engine, so both engines sort paths
/// (and therefore order their actions) the same way.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct RelPath(String);

/// A raw path could not be turned into a [`RelPath`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InvalidPath(pub String);

impl fmt::Display for InvalidPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid relative path: {}", self.0)
    }
}

impl std::error::Error for InvalidPath {}

impl RelPath {
    /// Parses and normalizes `raw` (redundant slashes are dropped).
    pub fn parse(raw: &str) -> Result<Self, InvalidPath> {
        let segments: Vec<&str> = raw.split('/').filter(|s| !s.is_empty()).collect();
        if segments.is_empty() {
            return Err(InvalidPath(format!(
                "Relative path must not be empty: '{raw}'"
            )));
        }
        if segments.iter().any(|s| *s == "." || *s == "..") {
            return Err(InvalidPath(format!(
                "Relative path must not contain . or ..: '{raw}'"
            )));
        }
        Ok(RelPath(segments.join("/")))
    }

    /// Like [`RelPath::parse`], for paths known to be valid. Panics otherwise.
    pub fn of(raw: &str) -> Self {
        Self::parse(raw).unwrap_or_else(|e| panic!("{e}"))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn name(&self) -> &str {
        self.0.rsplit('/').next().unwrap_or(&self.0)
    }

    pub fn parent(&self) -> Option<RelPath> {
        self.0.rfind('/').map(|i| RelPath(self.0[..i].to_string()))
    }

    pub fn segments(&self) -> impl Iterator<Item = &str> {
        self.0.split('/')
    }

    pub fn first_segment(&self) -> &str {
        self.0.split('/').next().unwrap_or(&self.0)
    }

    pub fn depth(&self) -> usize {
        self.0.bytes().filter(|b| *b == b'/').count() + 1
    }

    /// All ancestors, nearest first.
    pub fn ancestors(&self) -> Vec<RelPath> {
        let mut out = Vec::new();
        let mut current = self.parent();
        while let Some(p) = current {
            current = p.parent();
            out.push(p);
        }
        out
    }

    pub fn child(&self, name: &str) -> RelPath {
        RelPath::of(&format!("{}/{name}", self.0))
    }

    pub fn sibling(&self, name: &str) -> RelPath {
        match self.parent() {
            Some(p) => p.child(name),
            None => RelPath::of(name),
        }
    }

    pub fn is_ancestor_of(&self, other: &RelPath) -> bool {
        other.0.len() > self.0.len()
            && other.0.starts_with(&self.0)
            && other.0.as_bytes()[self.0.len()] == b'/'
    }

    /// Same path, or one is an ancestor of the other.
    pub fn overlaps(&self, other: &RelPath) -> bool {
        self == other || self.is_ancestor_of(other) || other.is_ancestor_of(self)
    }

    /// Replaces the prefix `from` (this path or an ancestor of it) with `to`.
    pub fn rebase(&self, from: &RelPath, to: &RelPath) -> RelPath {
        if self == from {
            to.clone()
        } else {
            RelPath::of(&format!("{}{}", to.0, &self.0[from.0.len()..]))
        }
    }
}

impl Ord for RelPath {
    fn cmp(&self, other: &Self) -> Ordering {
        utf16_cmp(&self.0, &other.0)
    }
}

impl PartialOrd for RelPath {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for RelPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl fmt::Debug for RelPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.0)
    }
}

/// String ordering by UTF-16 code units (the JVM's `String.compareTo`).
pub fn utf16_cmp(a: &str, b: &str) -> Ordering {
    if a.is_ascii() && b.is_ascii() {
        return a.cmp(b);
    }
    a.encode_utf16().cmp(b.encode_utf16())
}

/// One file or folder as found by the local scanner right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalEntry {
    pub path: RelPath,
    pub is_folder: bool,
    pub size: i64,
    /// Local last-modified time (epoch millis). Only ever compared with the local base value (rule 3).
    pub last_modified: i64,
    /// Lazily computed MD5 (lower-case hex). `None` when not hashed; see [`crate::plan::hash_requirements`].
    pub md5: Option<String>,
    pub document_id: Option<String>,
}

impl LocalEntry {
    pub fn file(path: RelPath, size: i64, last_modified: i64, md5: Option<String>) -> Self {
        LocalEntry {
            path,
            is_folder: false,
            size,
            last_modified,
            md5,
            document_id: None,
        }
    }

    pub fn folder(path: RelPath) -> Self {
        LocalEntry {
            path,
            is_folder: true,
            size: 0,
            last_modified: 0,
            md5: None,
            document_id: None,
        }
    }

    /// Folders only need to still be folders; files must keep size and mtime.
    pub fn matches(&self, planned: &LocalEntry) -> bool {
        self.is_folder == planned.is_folder
            && (self.is_folder
                || (self.size == planned.size && self.last_modified == planned.last_modified))
    }

    pub fn matches_base(&self, base: Option<&BaseEntry>) -> bool {
        base.is_some_and(|b| {
            self.size == b.local_size && self.last_modified == b.local_last_modified
        })
    }
}

pub const FOLDER_MIME_TYPE: &str = "application/vnd.google-apps.folder";
pub const GOOGLE_APPS_MIME_PREFIX: &str = "application/vnd.google-apps.";
pub const DEFAULT_MIME_TYPE: &str = "application/octet-stream";

/// One file or folder as found on Drive right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteEntry {
    pub path: RelPath,
    pub file_id: String,
    pub is_folder: bool,
    pub size: i64,
    /// Drive `md5Checksum`; `None` for Google-native files and folders.
    pub md5: Option<String>,
    pub version: i64,
    /// Drive modifiedTime (epoch millis). Only used by the NEWEST_WINS conflict policy.
    pub modified_time: i64,
    pub mime_type: String,
}

impl RemoteEntry {
    pub fn file(
        path: RelPath,
        file_id: impl Into<String>,
        size: i64,
        md5: Option<String>,
        version: i64,
    ) -> Self {
        RemoteEntry {
            path,
            file_id: file_id.into(),
            is_folder: false,
            size,
            md5,
            version,
            modified_time: 0,
            mime_type: DEFAULT_MIME_TYPE.to_string(),
        }
    }

    pub fn folder(path: RelPath, file_id: impl Into<String>) -> Self {
        RemoteEntry {
            path,
            file_id: file_id.into(),
            is_folder: true,
            size: 0,
            md5: None,
            version: 0,
            modified_time: 0,
            mime_type: FOLDER_MIME_TYPE.to_string(),
        }
    }

    /// Docs, Sheets, Slides, shortcuts, ...: no byte content, skipped in v1 (FR-S12, FR-S13).
    pub fn is_google_native(&self) -> bool {
        !self.is_folder && self.mime_type.starts_with(GOOGLE_APPS_MIME_PREFIX)
    }

    pub fn with_path(&self, path: RelPath) -> RemoteEntry {
        RemoteEntry {
            path,
            ..self.clone()
        }
    }

    /// Same file, same place, same content (md5 when both are known, otherwise the version).
    pub fn matches(&self, planned: &RemoteEntry) -> bool {
        let same_content = match (&self.md5, &planned.md5) {
            (Some(a), Some(b)) => a == b,
            _ => self.version == planned.version,
        };
        self.file_id == planned.file_id
            && self.path == planned.path
            && self.is_folder == planned.is_folder
            && same_content
    }
}

/// The state of one path at the last successful sync ("base"). Each side is compared only with its own values
/// here, never with the other side's timestamps (rule 3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaseEntry {
    pub path: RelPath,
    pub is_folder: bool,
    /// Content hash both sides had at last sync; `None` for folders.
    pub md5: Option<String>,
    pub local_size: i64,
    pub local_last_modified: i64,
    pub remote_file_id: Option<String>,
    pub remote_version: i64,
}

impl BaseEntry {
    pub fn folder(path: RelPath, remote_file_id: Option<String>) -> Self {
        BaseEntry {
            path,
            is_folder: true,
            md5: None,
            local_size: 0,
            local_last_modified: 0,
            remote_file_id,
            remote_version: 0,
        }
    }
}

/// Result of scanning one side. `Unavailable` must never be read as "everything was deleted" (rule 1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Snapshot<T> {
    Available(Vec<T>),
    Unavailable(String),
}

/// All base entries of a pair. A pair with no base at all (first sync, reinstall) is `None` at the call sites.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct BaseSnapshot {
    pub entries: Vec<BaseEntry>,
}

/// Per-pair sync direction (FR-P3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum SyncDirection {
    #[default]
    TwoWay,
    UploadOnly,
    DownloadOnly,
}

/// What to do when both sides changed the same file differently.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum ConflictPolicy {
    #[default]
    KeepBoth,
    /// The only place where timestamps of the two sides are compared; the UI must say so.
    NewestWins,
    LocalWins,
    RemoteWins,
    Ask,
}

/// Pause and ask when one run deletes more than `min_files` files AND more than `min_fraction` of the pair.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MassDeleteGuard {
    pub min_files: usize,
    pub min_fraction: f64,
}

impl Default for MassDeleteGuard {
    fn default() -> Self {
        MassDeleteGuard {
            min_files: 20,
            min_fraction: 0.10,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct PairSettings {
    pub direction: SyncDirection,
    pub conflict_policy: ConflictPolicy,
    /// One-way pairs only: propagate deletes from the source side to the destination.
    pub mirror_deletions: bool,
    pub mass_delete_guard: MassDeleteGuard,
}
