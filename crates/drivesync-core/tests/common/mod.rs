//! Planner test DSL, a copy of the phone engine's `Fixtures.kt`. Conventions:
//! - md5 and size are derived from a content string, so "same content" means "same string".
//! - Local last_modified and the base's local_last_modified default to DEFAULT_MTIME.
//! - Remote file_id defaults to "id:<path>", version to 1; the base points at the same id/version.
//!   So local("a", "v1"), remote("a", "v1"), base("a", "v1") is a file that is in sync on both sides.
#![allow(dead_code)]

use std::collections::HashMap;

pub use drivesync_core::plan::*;
pub use drivesync_core::testing::md5_hex;
pub use drivesync_core::*;

pub const DEFAULT_MTIME: i64 = 1_000;
pub const EDITED_MTIME: i64 = 2_000;
pub const STAMP_LABEL: &str = "conflict 2026-11-12 14-30 Pixel";

pub fn test_stamp() -> ConflictStamp {
    ConflictStamp {
        time: StampTime {
            year: 2026,
            month: 11,
            day: 12,
            hour: 14,
            minute: 30,
        },
        device_name: "Pixel".into(),
    }
}

pub fn md5_of(content: &str) -> String {
    md5_hex(content.as_bytes())
}

pub fn path(raw: &str) -> RelPath {
    RelPath::of(raw)
}

pub fn local(path: &str, content: &str) -> LocalEntry {
    local_with(path, content, DEFAULT_MTIME, true)
}

pub fn local_at(path: &str, content: &str, last_modified: i64) -> LocalEntry {
    local_with(path, content, last_modified, true)
}

pub fn local_unhashed(path: &str, content: &str, last_modified: i64) -> LocalEntry {
    local_with(path, content, last_modified, false)
}

pub fn local_with(path: &str, content: &str, last_modified: i64, hashed: bool) -> LocalEntry {
    LocalEntry {
        path: RelPath::of(path),
        is_folder: false,
        size: content.len() as i64,
        last_modified,
        md5: hashed.then(|| md5_of(content)),
        document_id: None,
    }
}

pub fn local_folder(path: &str) -> LocalEntry {
    LocalEntry::folder(RelPath::of(path))
}

/// Remote options, with the Kotlin defaults.
#[derive(Clone)]
pub struct R {
    pub file_id: Option<String>,
    pub version: i64,
    pub modified_time: i64,
    pub hashed: bool,
}

impl Default for R {
    fn default() -> Self {
        R {
            file_id: None,
            version: 1,
            modified_time: DEFAULT_MTIME,
            hashed: true,
        }
    }
}

pub fn remote(path: &str, content: &str) -> RemoteEntry {
    remote_with(path, content, R::default())
}

pub fn remote_v(path: &str, content: &str, version: i64) -> RemoteEntry {
    remote_with(
        path,
        content,
        R {
            version,
            ..R::default()
        },
    )
}

pub fn remote_id(path: &str, content: &str, file_id: &str) -> RemoteEntry {
    remote_with(
        path,
        content,
        R {
            file_id: Some(file_id.into()),
            ..R::default()
        },
    )
}

pub fn remote_with(path: &str, content: &str, o: R) -> RemoteEntry {
    RemoteEntry {
        path: RelPath::of(path),
        file_id: o.file_id.unwrap_or_else(|| format!("id:{path}")),
        is_folder: false,
        size: content.len() as i64,
        md5: o.hashed.then(|| md5_of(content)),
        version: o.version,
        modified_time: o.modified_time,
        mime_type: DEFAULT_MIME_TYPE.into(),
    }
}

pub fn remote_folder(path: &str) -> RemoteEntry {
    RemoteEntry::folder(RelPath::of(path), format!("id:{path}"))
}

pub fn remote_folder_id(path: &str, file_id: &str) -> RemoteEntry {
    RemoteEntry::folder(RelPath::of(path), file_id)
}

pub fn google_native(path: &str) -> RemoteEntry {
    google_native_kind(path, "document", &format!("id:{path}"))
}

pub fn google_native_kind(path: &str, kind: &str, file_id: &str) -> RemoteEntry {
    RemoteEntry {
        path: RelPath::of(path),
        file_id: file_id.into(),
        is_folder: false,
        size: 0,
        md5: None,
        version: 0,
        modified_time: 0,
        mime_type: format!("application/vnd.google-apps.{kind}"),
    }
}

pub fn base(path: &str, content: &str) -> BaseEntry {
    base_with(path, content, DEFAULT_MTIME, &format!("id:{path}"), 1)
}

pub fn base_with(
    path: &str,
    content: &str,
    local_last_modified: i64,
    remote_file_id: &str,
    remote_version: i64,
) -> BaseEntry {
    BaseEntry {
        path: RelPath::of(path),
        is_folder: false,
        md5: Some(md5_of(content)),
        local_size: content.len() as i64,
        local_last_modified,
        remote_file_id: Some(remote_file_id.into()),
        remote_version,
    }
}

pub fn base_folder(path: &str) -> BaseEntry {
    BaseEntry::folder(RelPath::of(path), Some(format!("id:{path}")))
}

/// The three entries of a file that is fully in sync.
#[derive(Clone)]
pub struct Synced {
    pub local: LocalEntry,
    pub remote: RemoteEntry,
    pub base: BaseEntry,
}

pub fn synced(path: &str, content: &str) -> Synced {
    Synced {
        local: local(path, content),
        remote: remote(path, content),
        base: base(path, content),
    }
}

pub fn settings(direction: SyncDirection, mirror_deletions: bool) -> PairSettings {
    PairSettings {
        direction,
        mirror_deletions,
        ..PairSettings::default()
    }
}

pub fn policy(p: ConflictPolicy) -> PairSettings {
    PairSettings {
        conflict_policy: p,
        ..PairSettings::default()
    }
}

/// Name of the n-th conflict copy of `raw` for the test stamp.
pub fn conflict_copy_n(raw: &str, n: usize) -> RelPath {
    let original = RelPath::of(raw);
    let name = original.name().to_string();
    let (stem, ext) = match name.rfind('.') {
        Some(dot) if dot > 0 => (name[..dot].to_string(), name[dot..].to_string()),
        _ => (name.clone(), String::new()),
    };
    let suffix = if n > 1 {
        format!(" {n}")
    } else {
        String::new()
    };
    original.sibling(&format!("{stem} ({STAMP_LABEL}{suffix}){ext}"))
}

pub fn conflict_copy(raw: &str) -> RelPath {
    conflict_copy_n(raw, 1)
}

#[derive(Default)]
pub struct PlanArgs {
    pub settings: PairSettings,
    pub deletions_confirmed: bool,
    pub resolutions: HashMap<RelPath, ConflictPolicy>,
}


pub fn plan_of_with(
    local: Vec<LocalEntry>,
    remote: Vec<RemoteEntry>,
    base: Option<Vec<BaseEntry>>,
    a: PlanArgs,
) -> PlanResult {
    plan(&PlanInput {
        local: Snapshot::Available(local),
        remote: Snapshot::Available(remote),
        base: base.map(|entries| BaseSnapshot { entries }),
        settings: a.settings,
        conflict_stamp: test_stamp(),
        deletions_confirmed: a.deletions_confirmed,
        resolutions: a.resolutions,
    })
    .expect("planner invariant")
}

pub fn plan_of(
    local: Vec<LocalEntry>,
    remote: Vec<RemoteEntry>,
    base: Option<Vec<BaseEntry>>,
) -> PlanResult {
    plan_of_with(local, remote, base, PlanArgs::default())
}

pub fn plan_of_s(
    local: Vec<LocalEntry>,
    remote: Vec<RemoteEntry>,
    base: Option<Vec<BaseEntry>>,
    s: PairSettings,
) -> PlanResult {
    plan_of_with(
        local,
        remote,
        base,
        PlanArgs {
            settings: s,
            ..PlanArgs::default()
        },
    )
}

/// An unrelated, in-sync file. It produces no action and keeps a side from looking "suddenly empty".
pub fn anchor() -> Synced {
    synced("zz-anchor.bin", "anchor")
}

/// Plans with the anchor added when a base exists (so deleting the file under test does not pause the pair)
/// and asserts the result is Ready.
pub fn plan_ready_with(
    mut local: Vec<LocalEntry>,
    mut remote: Vec<RemoteEntry>,
    base: Option<Vec<BaseEntry>>,
    a: PlanArgs,
) -> SyncPlan {
    let base = base.map(|mut b| {
        let an = anchor();
        local.push(an.local);
        remote.push(an.remote);
        b.push(an.base);
        b
    });
    ready(plan_of_with(local, remote, base, a))
}

pub fn plan_ready(
    local: Vec<LocalEntry>,
    remote: Vec<RemoteEntry>,
    base: Option<Vec<BaseEntry>>,
) -> SyncPlan {
    plan_ready_with(local, remote, base, PlanArgs::default())
}

pub fn plan_ready_s(
    local: Vec<LocalEntry>,
    remote: Vec<RemoteEntry>,
    base: Option<Vec<BaseEntry>>,
    s: PairSettings,
) -> SyncPlan {
    plan_ready_with(
        local,
        remote,
        base,
        PlanArgs {
            settings: s,
            ..PlanArgs::default()
        },
    )
}

pub fn ready(result: PlanResult) -> SyncPlan {
    match result {
        PlanResult::Ready(p) => p,
        other => panic!("expected Ready, got {other:?}"),
    }
}

pub fn paused(result: PlanResult) -> PauseReason {
    match result {
        PlanResult::Paused(r) => r,
        other => panic!("expected Paused, got {other:?}"),
    }
}

pub fn assert_nothing_to_do(plan: &SyncPlan) {
    assert_eq!(plan.actions, vec![], "actions");
    assert_eq!(plan.conflicts, vec![], "conflicts");
}

// ---- Action constructors, named like the phone engine's classes ----

pub fn upload(path: &RelPath, local: &LocalEntry, replaces: Option<&RemoteEntry>) -> SyncAction {
    SyncAction::Upload {
        path: path.clone(),
        local: local.clone(),
        replaces: replaces.cloned(),
    }
}

pub fn download(path: &RelPath, remote: &RemoteEntry, replaces: Option<&LocalEntry>) -> SyncAction {
    SyncAction::Download {
        path: path.clone(),
        remote: remote.clone(),
        replaces: replaces.cloned(),
    }
}

pub fn link(path: &RelPath, local: &LocalEntry, remote: &RemoteEntry) -> SyncAction {
    SyncAction::Link {
        path: path.clone(),
        local: local.clone(),
        remote: remote.clone(),
    }
}

pub fn forget(path: &RelPath) -> SyncAction {
    SyncAction::ForgetBase { path: path.clone() }
}

pub fn trash(path: &RelPath, remote: &RemoteEntry) -> SyncAction {
    SyncAction::TrashRemote {
        path: path.clone(),
        remote: remote.clone(),
    }
}

pub fn recycle(path: &RelPath, local: &LocalEntry) -> SyncAction {
    SyncAction::RecycleLocal {
        path: path.clone(),
        local: local.clone(),
    }
}

pub fn create_local_folder(path: &RelPath) -> SyncAction {
    SyncAction::CreateLocalFolder { path: path.clone() }
}

pub fn create_remote_folder(path: &RelPath) -> SyncAction {
    SyncAction::CreateRemoteFolder { path: path.clone() }
}

pub fn move_remote(
    path: &RelPath,
    from: &RelPath,
    remote: &RemoteEntry,
    reason: MoveReason,
) -> SyncAction {
    SyncAction::MoveRemote {
        path: path.clone(),
        from: from.clone(),
        remote: remote.clone(),
        reason,
    }
}

pub fn move_local(
    path: &RelPath,
    from: &RelPath,
    local: &LocalEntry,
    reason: MoveReason,
    remote: Option<&RemoteEntry>,
) -> SyncAction {
    SyncAction::MoveLocal {
        path: path.clone(),
        from: from.clone(),
        local: local.clone(),
        reason,
        remote: remote.cloned(),
    }
}

pub fn conflict(
    path: &RelPath,
    kind: ConflictKind,
    resolution: ConflictResolution,
    copy: Option<RelPath>,
) -> Conflict {
    Conflict {
        path: path.clone(),
        kind,
        resolution,
        conflict_copy: copy,
    }
}

pub fn skipped(path: &RelPath, reason: SkipReason) -> Skipped {
    Skipped {
        path: path.clone(),
        reason,
    }
}

pub const ALL_DIRECTIONS: [SyncDirection; 3] = [
    SyncDirection::TwoWay,
    SyncDirection::UploadOnly,
    SyncDirection::DownloadOnly,
];
pub const ALL_POLICIES: [ConflictPolicy; 5] = [
    ConflictPolicy::KeepBoth,
    ConflictPolicy::NewestWins,
    ConflictPolicy::LocalWins,
    ConflictPolicy::RemoteWins,
    ConflictPolicy::Ask,
];
