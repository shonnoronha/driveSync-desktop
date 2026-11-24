use std::collections::HashMap;

use crate::model::{
    BaseSnapshot, ConflictPolicy, LocalEntry, PairSettings, RelPath, RemoteEntry, Snapshot,
};

/// One step for the executor. Entries carried by an action are the state the planner saw; the executor must
/// re-check them right before writing and re-plan the file if they changed (rule 4).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncAction {
    CreateLocalFolder {
        path: RelPath,
    },
    CreateRemoteFolder {
        path: RelPath,
    },
    /// Rename/move a Drive file from `from` to `path`.
    MoveRemote {
        path: RelPath,
        from: RelPath,
        remote: RemoteEntry,
        reason: MoveReason,
    },
    /// Rename/move a local file from `from` to `path`. For a detected Drive move, `remote` is the moved Drive
    /// file, whose new version goes into the base (Drive bumps the version on a rename).
    MoveLocal {
        path: RelPath,
        from: RelPath,
        local: LocalEntry,
        reason: MoveReason,
        remote: Option<RemoteEntry>,
    },
    /// Upload `local` to `path`. `replaces` is the Drive file to overwrite (expected state), or `None` to create.
    Upload {
        path: RelPath,
        local: LocalEntry,
        replaces: Option<RemoteEntry>,
    },
    /// Download `remote` to `path`. `replaces` is the local file to overwrite (expected state), or `None`.
    Download {
        path: RelPath,
        remote: RemoteEntry,
        replaces: Option<LocalEntry>,
    },
    /// Both sides already match: record them as the new base without any transfer.
    Link {
        path: RelPath,
        local: LocalEntry,
        remote: RemoteEntry,
    },
    /// Drop the base entry (deleted on both sides, or a delete that is deliberately not propagated).
    ForgetBase {
        path: RelPath,
    },
    /// Move to Drive trash, never a permanent delete (rule 10).
    TrashRemote {
        path: RelPath,
        remote: RemoteEntry,
    },
    /// Move to the local recycle folder, never a permanent delete (rule 10).
    RecycleLocal {
        path: RelPath,
        local: LocalEntry,
    },
}

impl SyncAction {
    pub fn path(&self) -> &RelPath {
        match self {
            SyncAction::CreateLocalFolder { path }
            | SyncAction::CreateRemoteFolder { path }
            | SyncAction::MoveRemote { path, .. }
            | SyncAction::MoveLocal { path, .. }
            | SyncAction::Upload { path, .. }
            | SyncAction::Download { path, .. }
            | SyncAction::Link { path, .. }
            | SyncAction::ForgetBase { path }
            | SyncAction::TrashRemote { path, .. }
            | SyncAction::RecycleLocal { path, .. } => path,
        }
    }

    /// The class name the phone engine uses, for summaries and logs.
    pub fn kind(&self) -> &'static str {
        match self {
            SyncAction::CreateLocalFolder { .. } => "CreateLocalFolder",
            SyncAction::CreateRemoteFolder { .. } => "CreateRemoteFolder",
            SyncAction::MoveRemote { .. } => "MoveRemote",
            SyncAction::MoveLocal { .. } => "MoveLocal",
            SyncAction::Upload { .. } => "Upload",
            SyncAction::Download { .. } => "Download",
            SyncAction::Link { .. } => "Link",
            SyncAction::ForgetBase { .. } => "ForgetBase",
            SyncAction::TrashRemote { .. } => "TrashRemote",
            SyncAction::RecycleLocal { .. } => "RecycleLocal",
        }
    }

    pub fn is_delete(&self) -> bool {
        matches!(
            self,
            SyncAction::TrashRemote { .. } | SyncAction::RecycleLocal { .. }
        )
    }

    pub fn is_file_delete(&self) -> bool {
        match self {
            SyncAction::TrashRemote { remote, .. } => !remote.is_folder,
            SyncAction::RecycleLocal { local, .. } => !local.is_folder,
            _ => false,
        }
    }

    /// Paths this action writes, for the executor's overlap blocking.
    pub fn touched_paths(&self) -> Vec<RelPath> {
        match self {
            SyncAction::MoveRemote { path, from, .. }
            | SyncAction::MoveLocal { path, from, .. } => {
                vec![path.clone(), from.clone()]
            }
            other => vec![other.path().clone()],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MoveReason {
    /// The user renamed/moved the file on the other side; the base entry moves with it.
    DetectedMove,
    /// Keep-both conflict: the losing version is renamed to its conflict-copy name.
    ConflictCopy,
    /// A same-name Drive duplicate is renamed so every file has a unique path (FR-S13).
    DuplicateRename,
}

/// Local wall-clock time used in conflict-copy names (no time zone: like `LocalDateTime`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StampTime {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
}

/// Used to name conflict copies: `report (conflict 2026-11-12 14-30 Pixel).docx`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConflictStamp {
    pub time: StampTime,
    pub device_name: String,
}

/// Everything the planner needs. The planner is a pure function of this value.
#[derive(Debug, Clone)]
pub struct PlanInput {
    pub local: Snapshot<LocalEntry>,
    pub remote: Snapshot<RemoteEntry>,
    /// `None` = no base at all (first sync, reinstall, cleared data): merge only, never delete (rule 7).
    pub base: Option<BaseSnapshot>,
    pub settings: PairSettings,
    pub conflict_stamp: ConflictStamp,
    /// Set after the user confirmed a mass delete for this run.
    pub deletions_confirmed: bool,
    /// The user's per-file answers to pending conflicts; they override the pair's policy for those paths.
    pub resolutions: HashMap<RelPath, ConflictPolicy>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PlanResult {
    /// Nothing may run; the pair needs attention (rule 1).
    Paused(PauseReason),
    /// The mass-delete guard tripped (FR-S6). Run `plan` only after the user confirms.
    NeedsDeleteConfirmation {
        plan: SyncPlan,
        delete_count: usize,
        pair_file_count: usize,
    },
    Ready(SyncPlan),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PauseReason {
    LocalUnreachable(String),
    RemoteUnreachable(String),
    /// The local side has no files although the base has some.
    LocalSuddenlyEmpty,
    /// The Drive side has no files although the base has some.
    RemoteSuddenlyEmpty,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SyncPlan {
    /// Ordered: folder creation, moves, uploads, downloads, base bookkeeping, then deletes (deepest first).
    pub actions: Vec<SyncAction>,
    pub conflicts: Vec<Conflict>,
    pub skipped: Vec<Skipped>,
}

impl SyncPlan {
    pub fn delete_count(&self) -> usize {
        self.actions.iter().filter(|a| a.is_file_delete()).count()
    }

    /// Compact "Type:path" rendering, for order checks and logs.
    pub fn summary(&self) -> Vec<String> {
        self.actions
            .iter()
            .map(|a| format!("{}:{}", a.kind(), a.path()))
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    pub path: RelPath,
    pub kind: ConflictKind,
    pub resolution: ConflictResolution,
    /// Where the losing version is kept, for `KeptBoth`.
    pub conflict_copy: Option<RelPath>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConflictKind {
    BothModified,
    BothNew,
    LocalModifiedRemoteDeleted,
    LocalDeletedRemoteModified,
    /// One-way pair: the destination side changed a file that the source side still has.
    DestinationModified,
    /// Two files with the same name in one Drive folder (FR-S13).
    DuplicateRemoteName,
    /// A file on one side and a folder on the other side (or in the base) at the same path.
    TypeMismatch,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConflictResolution {
    KeptBoth,
    LocalWon,
    RemoteWon,
    /// Modify/delete conflict: the modified version is kept and copied back.
    KeptModified,
    /// Waiting for the user (ASK policy, or no safe automatic resolution). No actions were planned.
    Pending,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skipped {
    pub path: RelPath,
    pub reason: SkipReason,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SkipReason {
    /// Docs, Sheets, Slides, shortcuts (FR-S12).
    GoogleNative,
    /// Upload-only pair: an extra same-name Drive file is left alone.
    DuplicateRemoteName,
}

/// The planner found itself producing an unsafe plan; the run must stop (never happens in correct code).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlanInvariantViolation(pub String);

impl std::fmt::Display for PlanInvariantViolation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for PlanInvariantViolation {}
