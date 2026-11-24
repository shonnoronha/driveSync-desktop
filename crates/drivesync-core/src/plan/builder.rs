//! The three-way plan builder: one function per decision of the PRD 3.3 matrix and the 3.9 rules.
//! A line-by-line port of the phone engine's `PlanBuilder`; keep the two in step.

use std::collections::{BTreeMap, HashMap, HashSet};

use super::rules::ConflictNamer;
use super::types::*;
use crate::model::*;

/// How one side of a file compares with its own base value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Change {
    /// No base entry and not present.
    Absent,
    /// No base entry, present now.
    New,
    Unchanged,
    Modified,
    /// Base entry exists, not present now.
    Deleted,
}

impl Change {
    pub fn is_present_change(self) -> bool {
        matches!(self, Change::New | Change::Modified)
    }

    pub fn is_quiet(self) -> bool {
        matches!(self, Change::Unchanged | Change::Absent)
    }
}

pub fn local_change(local: Option<&LocalEntry>, base: Option<&BaseEntry>) -> Change {
    match (local, base) {
        (None, None) => Change::Absent,
        (Some(_), None) => Change::New,
        (None, Some(_)) => Change::Deleted,
        (Some(l), Some(b)) => {
            if l.size == b.local_size && l.last_modified == b.local_last_modified {
                Change::Unchanged
            } else if l.md5.is_some() && l.md5 == b.md5 {
                // Metadata changed but content did not (touched file).
                Change::Unchanged
            } else {
                // Unknown hash: assume modified. Worst case is a keep-both conflict, never a lost edit.
                Change::Modified
            }
        }
    }
}

pub fn remote_change(remote: Option<&RemoteEntry>, base: Option<&BaseEntry>) -> Change {
    match (remote, base) {
        (None, None) => Change::Absent,
        (Some(_), None) => Change::New,
        (None, Some(_)) => Change::Deleted,
        (Some(r), Some(b)) => match (&r.md5, &b.md5) {
            (Some(rm), Some(bm)) => {
                if rm == bm {
                    Change::Unchanged
                } else {
                    Change::Modified
                }
            }
            _ if b.remote_file_id.as_deref() == Some(r.file_id.as_str())
                && r.version == b.remote_version =>
            {
                Change::Unchanged
            }
            _ => Change::Modified,
        },
    }
}

/// One file path with its three states.
struct FileCase {
    path: RelPath,
    local: Option<LocalEntry>,
    remote: Option<RemoteEntry>,
    base: Option<BaseEntry>,
    ls: Change,
    rs: Change,
}

impl FileCase {
    fn new(
        path: RelPath,
        local: Option<LocalEntry>,
        remote: Option<RemoteEntry>,
        base: Option<BaseEntry>,
    ) -> Self {
        let ls = local_change(local.as_ref(), base.as_ref());
        let rs = remote_change(remote.as_ref(), base.as_ref());
        FileCase {
            path,
            local,
            remote,
            base,
            ls,
            rs,
        }
    }

    fn l(&self) -> &LocalEntry {
        self.local
            .as_ref()
            .unwrap_or_else(|| panic!("no local entry at {}", self.path))
    }

    fn r(&self) -> &RemoteEntry {
        self.remote
            .as_ref()
            .unwrap_or_else(|| panic!("no remote entry at {}", self.path))
    }

    /// True only when both hashes are known and equal. An unchanged side inherits the base hash.
    fn same_content(&self) -> bool {
        let base_md5 = self.base.as_ref().and_then(|b| b.md5.clone());
        let local_md5 = self.local.as_ref().and_then(|l| l.md5.clone()).or_else(|| {
            if self.ls == Change::Unchanged {
                base_md5.clone()
            } else {
                None
            }
        });
        let remote_md5 = self
            .remote
            .as_ref()
            .and_then(|r| r.md5.clone())
            .or_else(|| {
                if self.rs == Change::Unchanged {
                    base_md5.clone()
                } else {
                    None
                }
            });
        local_md5.is_some() && local_md5 == remote_md5
    }

    /// Both sides unchanged, but the base holds outdated metadata (touched file, new Drive version/id).
    fn base_is_stale(&self) -> bool {
        let Some(b) = &self.base else { return false };
        let (l, r) = (self.l(), self.r());
        l.size != b.local_size
            || l.last_modified != b.local_last_modified
            || b.remote_file_id.as_deref() != Some(r.file_id.as_str())
            || r.version != b.remote_version
    }
}

/// Counts surviving descendants per folder so a folder delete never takes live files with it.
struct SurvivorIndex {
    present: HashSet<RelPath>,
    descendants: HashMap<RelPath, i64>,
}

impl SurvivorIndex {
    fn new<'a>(initial: impl IntoIterator<Item = &'a RelPath>) -> Self {
        let mut index = SurvivorIndex {
            present: HashSet::new(),
            descendants: HashMap::new(),
        };
        for p in initial {
            index.add(p);
        }
        index
    }

    fn bump(&mut self, path: &RelPath, delta: i64) {
        for a in path.ancestors() {
            *self.descendants.entry(a).or_insert(0) += delta;
        }
    }

    fn add(&mut self, path: &RelPath) {
        if self.present.insert(path.clone()) {
            self.bump(path, 1);
        }
    }

    fn remove(&mut self, path: &RelPath) {
        if self.present.remove(path) {
            self.bump(path, -1);
        }
    }

    /// Something we never delete lives at `path` (even if a same-path entry goes): keep all its ancestors.
    fn pin(&mut self, path: &RelPath) {
        self.bump(path, 1);
    }

    fn has_descendants(&self, path: &RelPath) -> bool {
        self.descendants.get(path).copied().unwrap_or(0) > 0
    }
}

pub(crate) struct PlanBuilder<'a> {
    settings: PairSettings,
    resolutions: &'a HashMap<RelPath, ConflictPolicy>,
    direction: SyncDirection,
    uploads_allowed: bool,
    downloads_allowed: bool,
    local_by_path: HashMap<RelPath, LocalEntry>,
    base_by_path: HashMap<RelPath, BaseEntry>,
    remote_by_path: HashMap<RelPath, RemoteEntry>,
    remote_duplicates: BTreeMap<RelPath, Vec<RemoteEntry>>,
    /// Drive has both a file and a folder with this name: a type mismatch, never planned.
    remote_mixed_kinds: HashSet<RelPath>,
    actions: Vec<SyncAction>,
    conflicts: Vec<Conflict>,
    skipped: Vec<Skipped>,
    handled: HashSet<RelPath>,
    local_after: SurvivorIndex,
    remote_after: SurvivorIndex,
    namer: ConflictNamer,
}

impl<'a> PlanBuilder<'a> {
    pub(crate) fn new(
        local: Vec<LocalEntry>,
        remote: Vec<RemoteEntry>,
        input: &'a PlanInput,
        pre_skipped: Vec<Skipped>,
        local_untracked: Vec<RelPath>,
        remote_untracked: Vec<RelPath>,
    ) -> Self {
        let settings = input.settings;
        let direction = settings.direction;
        let local_by_path: HashMap<RelPath, LocalEntry> =
            local.into_iter().map(|e| (e.path.clone(), e)).collect();
        let base_by_path: HashMap<RelPath, BaseEntry> = input
            .base
            .as_ref()
            .map(|b| {
                b.entries
                    .iter()
                    .map(|e| (e.path.clone(), e.clone()))
                    .collect()
            })
            .unwrap_or_default();

        // Group Drive entries by path, keeping scan order inside each group.
        let mut groups: Vec<(RelPath, Vec<RemoteEntry>)> = Vec::new();
        let mut group_index: HashMap<RelPath, usize> = HashMap::new();
        for r in remote {
            match group_index.get(&r.path) {
                Some(&i) => groups[i].1.push(r),
                None => {
                    group_index.insert(r.path.clone(), groups.len());
                    groups.push((r.path.clone(), vec![r]));
                }
            }
        }

        let mut remote_by_path = HashMap::new();
        let mut remote_duplicates = BTreeMap::new();
        let mut remote_mixed_kinds = HashSet::new();
        for (path, group) in &groups {
            let base = base_by_path.get(path);
            let primary = choose_primary(group, base);
            remote_by_path.insert(path.clone(), group[primary].clone());
            let mixed = group.iter().any(|e| e.is_folder) && group.iter().any(|e| !e.is_folder);
            // A folder may win a mixed name only if base and local don't say this path is a file.
            let folder_wins = base.is_none_or(|b| b.is_folder)
                && local_by_path.get(path).is_none_or(|l| l.is_folder);
            let mut extras: Vec<RemoteEntry> = group
                .iter()
                .enumerate()
                .filter(|(i, e)| *i != primary && !e.is_folder)
                .map(|(_, e)| e.clone())
                .collect();
            extras.sort_by(|a, b| utf16_cmp(&a.file_id, &b.file_id));
            if mixed && !folder_wins {
                remote_mixed_kinds.insert(path.clone());
            } else if !extras.is_empty() {
                remote_duplicates.insert(path.clone(), extras);
            }
        }

        let mut local_after = SurvivorIndex::new(local_by_path.keys());
        let mut remote_after = SurvivorIndex::new(remote_by_path.keys());
        for p in &local_untracked {
            local_after.pin(p);
        }
        for p in &remote_untracked {
            remote_after.pin(p);
        }
        for p in &remote_mixed_kinds {
            remote_after.pin(p);
        }
        let mut taken: HashSet<RelPath> = local_by_path.keys().cloned().collect();
        taken.extend(groups.iter().map(|(p, _)| p.clone()));
        taken.extend(base_by_path.keys().cloned());
        taken.extend(remote_untracked.iter().cloned());
        let namer = ConflictNamer::new(&input.conflict_stamp, taken);

        PlanBuilder {
            settings,
            resolutions: &input.resolutions,
            direction,
            uploads_allowed: direction != SyncDirection::DownloadOnly,
            downloads_allowed: direction != SyncDirection::UploadOnly,
            local_by_path,
            base_by_path,
            remote_by_path,
            remote_duplicates,
            remote_mixed_kinds,
            actions: Vec::new(),
            conflicts: Vec::new(),
            skipped: pre_skipped,
            handled: HashSet::new(),
            local_after,
            remote_after,
            namer,
        }
    }

    pub(crate) fn build(mut self) -> SyncPlan {
        self.plan_duplicates();
        if self.downloads_allowed {
            self.detect_remote_moves();
        }
        if self.uploads_allowed {
            self.detect_local_moves();
        }

        let mut all: HashSet<RelPath> = self.local_by_path.keys().cloned().collect();
        all.extend(self.remote_by_path.keys().cloned());
        all.extend(self.base_by_path.keys().cloned());
        let mut all_paths: Vec<RelPath> = all
            .into_iter()
            .filter(|p| !self.handled.contains(p))
            .collect();
        all_paths.sort();

        let mismatched: HashSet<RelPath> = all_paths
            .iter()
            .filter(|p| self.remote_mixed_kinds.contains(*p) || self.kinds_at(p).len() > 1)
            .cloned()
            .collect();
        for p in &all_paths {
            if mismatched.contains(p) {
                self.conflicts.push(Conflict {
                    path: p.clone(),
                    kind: ConflictKind::TypeMismatch,
                    resolution: ConflictResolution::Pending,
                    conflict_copy: None,
                });
            }
        }

        let mut folders = Vec::new();
        for path in all_paths {
            if mismatched.contains(&path) || path.ancestors().iter().any(|a| mismatched.contains(a))
            {
                continue;
            }
            let is_folder = self.kinds_at(&path).into_iter().next().unwrap_or(false);
            if is_folder {
                folders.push(path);
            } else {
                let c = FileCase::new(
                    path.clone(),
                    self.local_by_path.get(&path).cloned(),
                    self.remote_by_path.get(&path).cloned(),
                    self.base_by_path.get(&path).cloned(),
                );
                self.plan_file(c);
            }
        }
        self.plan_folders(folders);

        let mut actions = self.actions;
        actions.sort_by(action_order);
        let mut conflicts = self.conflicts;
        conflicts.sort_by(|a, b| a.path.cmp(&b.path));
        let mut skipped = self.skipped;
        skipped.sort_by(|a, b| a.path.cmp(&b.path));
        SyncPlan {
            actions,
            conflicts,
            skipped,
        }
    }

    fn kinds_at(&self, path: &RelPath) -> HashSet<bool> {
        [
            self.local_by_path.get(path).map(|e| e.is_folder),
            self.remote_by_path.get(path).map(|e| e.is_folder),
            self.base_by_path.get(path).map(|e| e.is_folder),
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    // ---- Drive duplicates (FR-S13) ----

    fn plan_duplicates(&mut self) {
        let dupes = std::mem::take(&mut self.remote_duplicates);
        for (path, extras) in &dupes {
            for extra in extras {
                if self.downloads_allowed {
                    let copy = self.namer.conflict_path(path);
                    self.add(SyncAction::MoveRemote {
                        path: copy.clone(),
                        from: path.clone(),
                        remote: extra.clone(),
                        reason: MoveReason::DuplicateRename,
                    });
                    self.add(SyncAction::Download {
                        path: copy.clone(),
                        remote: extra.with_path(copy.clone()),
                        replaces: None,
                    });
                    self.conflicts.push(Conflict {
                        path: path.clone(),
                        kind: ConflictKind::DuplicateRemoteName,
                        resolution: ConflictResolution::KeptBoth,
                        conflict_copy: Some(copy),
                    });
                } else {
                    // Left alone on Drive: it must keep its folder alive.
                    self.skipped.push(Skipped {
                        path: path.clone(),
                        reason: SkipReason::DuplicateRemoteName,
                    });
                    self.remote_after.pin(path);
                }
            }
        }
        self.remote_duplicates = dupes;
    }

    // ---- Move detection (FR-S5) ----

    /// A Drive file kept its id but changed path, while the local copy is untouched: move the local file.
    fn detect_remote_moves(&mut self) {
        let remote_by_id: HashMap<String, RemoteEntry> = self
            .remote_by_path
            .values()
            .filter(|r| !r.is_folder)
            .map(|r| (r.file_id.clone(), r.clone()))
            .collect();
        let mut candidates: Vec<BaseEntry> = self.base_by_path.values().cloned().collect();
        candidates.sort_by(|a, b| a.path.cmp(&b.path));
        for b in candidates {
            if b.is_folder
                || self.handled.contains(&b.path)
                || self.remote_by_path.contains_key(&b.path)
            {
                continue;
            }
            let r = b
                .remote_file_id
                .as_ref()
                .and_then(|id| remote_by_id.get(id))
                .cloned();
            let l = self.local_by_path.get(&b.path).cloned();
            if let (Some(r), Some(l)) = (r, l)
                && self.is_remote_move(&b, &l, &r)
            {
                let target = r.path.clone();
                self.add(SyncAction::MoveLocal {
                    path: target.clone(),
                    from: b.path.clone(),
                    local: l,
                    reason: MoveReason::DetectedMove,
                    remote: Some(r),
                });
                self.handled.insert(b.path.clone());
                self.handled.insert(target);
            }
        }
    }

    fn is_remote_move(&self, b: &BaseEntry, l: &LocalEntry, r: &RemoteEntry) -> bool {
        let target = &r.path;
        let target_free = !self.handled.contains(target)
            && !self.base_by_path.contains_key(target)
            && !self.local_by_path.contains_key(target);
        let unchanged = local_change(Some(l), Some(b)) == Change::Unchanged
            && remote_change(Some(r), Some(b)) == Change::Unchanged;
        !l.is_folder && *target != b.path && target_free && unchanged
    }

    /// A base file vanished locally and a new local file has the same size + MD5: move the Drive file.
    fn detect_local_moves(&mut self) {
        let mut gone: BTreeMap<(i64, String), Vec<BaseEntry>> = BTreeMap::new();
        for b in self
            .base_by_path
            .values()
            .filter(|b| self.vanished_locally(b))
        {
            gone.entry((b.local_size, b.md5.clone().unwrap_or_default()))
                .or_default()
                .push(b.clone());
        }
        let mut fresh: HashMap<(i64, String), Vec<LocalEntry>> = HashMap::new();
        for l in self
            .local_by_path
            .values()
            .filter(|l| self.appeared_locally(l))
        {
            fresh
                .entry((l.size, l.md5.clone().unwrap_or_default()))
                .or_default()
                .push(l.clone());
        }
        // Kotlin sorts these keys by size, then by the md5 string (UTF-16 order; hex is ASCII).
        for (key, olds) in gone {
            let (Some(old), Some(new)) = (single(&olds), fresh.get(&key).and_then(|v| single(v)))
            else {
                continue;
            };
            let remote = self.remote_by_path[&old.path].clone();
            let (new_path, old_path) = (new.path.clone(), old.path.clone());
            self.add(SyncAction::MoveRemote {
                path: new_path.clone(),
                from: old_path.clone(),
                remote,
                reason: MoveReason::DetectedMove,
            });
            self.handled.insert(old_path);
            self.handled.insert(new_path);
        }
    }

    /// A synced file missing locally whose Drive copy is untouched.
    fn vanished_locally(&self, b: &BaseEntry) -> bool {
        let r = self.remote_by_path.get(&b.path);
        let candidate = !b.is_folder
            && b.md5.is_some()
            && !self.handled.contains(&b.path)
            && !self.local_by_path.contains_key(&b.path);
        candidate
            && r.is_some_and(|r| {
                !r.is_folder && remote_change(Some(r), Some(b)) == Change::Unchanged
            })
    }

    /// A hashed local file that exists nowhere else yet.
    fn appeared_locally(&self, l: &LocalEntry) -> bool {
        !l.is_folder
            && l.md5.is_some()
            && !self.handled.contains(&l.path)
            && !self.base_by_path.contains_key(&l.path)
            && !self.remote_by_path.contains_key(&l.path)
    }

    // ---- Files (PRD 3.3 matrix) ----

    fn plan_file(&mut self, c: FileCase) {
        match self.direction {
            SyncDirection::TwoWay => self.two_way(c),
            SyncDirection::UploadOnly => self.upload_only(c),
            SyncDirection::DownloadOnly => self.download_only(c),
        }
    }

    fn upload(c: &FileCase, replaces: Option<RemoteEntry>) -> SyncAction {
        SyncAction::Upload {
            path: c.path.clone(),
            local: c.l().clone(),
            replaces,
        }
    }

    fn download(c: &FileCase, replaces: Option<LocalEntry>) -> SyncAction {
        SyncAction::Download {
            path: c.path.clone(),
            remote: c.r().clone(),
            replaces,
        }
    }

    fn two_way(&mut self, c: FileCase) {
        use Change::*;
        let (ls, rs) = (c.ls, c.rs);
        if ls == Unchanged && rs == Unchanged {
            self.refresh_base(&c);
        } else if ls.is_present_change() && rs.is_quiet() {
            self.add(Self::upload(&c, c.remote.clone()));
        } else if ls.is_quiet() && rs.is_present_change() {
            self.add(Self::download(&c, c.local.clone()));
        } else if ls == Deleted && rs == Unchanged {
            self.add(SyncAction::TrashRemote {
                path: c.path.clone(),
                remote: c.r().clone(),
            });
        } else if ls == Unchanged && rs == Deleted {
            self.add(SyncAction::RecycleLocal {
                path: c.path.clone(),
                local: c.l().clone(),
            });
        } else if ls == Deleted && rs == Deleted {
            self.add(SyncAction::ForgetBase {
                path: c.path.clone(),
            });
        } else if ls == Modified && rs == Deleted {
            let restore = Self::upload(&c, None);
            self.keep_modified(&c, ConflictKind::LocalModifiedRemoteDeleted, restore);
        } else if ls == Deleted && rs == Modified {
            let restore = Self::download(&c, None);
            self.keep_modified(&c, ConflictKind::LocalDeletedRemoteModified, restore);
        } else {
            // MODIFIED/MODIFIED or NEW/NEW
            self.both_changed(&c);
        }
    }

    fn upload_only(&mut self, c: FileCase) {
        use Change::*;
        let (ls, rs) = (c.ls, c.rs);
        if ls == Unchanged && rs == Unchanged {
            self.refresh_base(&c);
        } else if ls.is_present_change() && rs.is_quiet() {
            self.add(Self::upload(&c, c.remote.clone()));
        } else if (ls == Unchanged || ls == Modified) && rs == Deleted {
            // Backup copy vanished from Drive: restore it.
            self.add(Self::upload(&c, None));
        } else if ls == Absent {
            // A Drive-only file in a backup pair is not ours to download.
        } else if ls == Deleted {
            let action = if self.settings.mirror_deletions && rs == Unchanged {
                SyncAction::TrashRemote {
                    path: c.path.clone(),
                    remote: c.r().clone(),
                }
            } else {
                SyncAction::ForgetBase {
                    path: c.path.clone(),
                }
            };
            self.add(action);
        } else {
            self.destination_changed(&c);
        }
    }

    fn download_only(&mut self, c: FileCase) {
        use Change::*;
        let (ls, rs) = (c.ls, c.rs);
        if ls == Unchanged && rs == Unchanged {
            self.refresh_base(&c);
        } else if rs.is_present_change() && ls.is_quiet() {
            self.add(Self::download(&c, c.local.clone()));
        } else if (rs == Unchanged || rs == Modified) && ls == Deleted {
            self.add(Self::download(&c, None));
        } else if rs == Absent {
            // Nothing to do.
        } else if rs == Deleted {
            let action = if self.settings.mirror_deletions && ls == Unchanged {
                SyncAction::RecycleLocal {
                    path: c.path.clone(),
                    local: c.l().clone(),
                }
            } else {
                SyncAction::ForgetBase {
                    path: c.path.clone(),
                }
            };
            self.add(action);
        } else {
            self.destination_changed(&c);
        }
    }

    /// The user's answer for this file, else the pair's policy.
    fn policy_for(&self, path: &RelPath) -> ConflictPolicy {
        self.resolutions
            .get(path)
            .copied()
            .unwrap_or(self.settings.conflict_policy)
    }

    fn conflict(
        &mut self,
        path: &RelPath,
        kind: ConflictKind,
        resolution: ConflictResolution,
        copy: Option<RelPath>,
    ) {
        self.conflicts.push(Conflict {
            path: path.clone(),
            kind,
            resolution,
            conflict_copy: copy,
        });
    }

    fn refresh_base(&mut self, c: &FileCase) {
        if c.base_is_stale() {
            self.add(SyncAction::Link {
                path: c.path.clone(),
                local: c.l().clone(),
                remote: c.r().clone(),
            });
        }
    }

    /// Modify/delete conflicts always keep the modified version, unless the policy is ASK.
    fn keep_modified(&mut self, c: &FileCase, kind: ConflictKind, restore: SyncAction) {
        if self.policy_for(&c.path) == ConflictPolicy::Ask {
            self.conflict(&c.path, kind, ConflictResolution::Pending, None);
        } else {
            self.add(restore);
            self.conflict(&c.path, kind, ConflictResolution::KeptModified, None);
        }
    }

    fn both_changed(&mut self, c: &FileCase) {
        if c.same_content() {
            self.add(SyncAction::Link {
                path: c.path.clone(),
                local: c.l().clone(),
                remote: c.r().clone(),
            });
            return;
        }
        let kind = if c.base.is_none() {
            ConflictKind::BothNew
        } else {
            ConflictKind::BothModified
        };
        match self.policy_for(&c.path) {
            ConflictPolicy::KeepBoth => self.keep_both_two_way(c, kind),
            ConflictPolicy::LocalWins => self.local_wins(c, kind),
            ConflictPolicy::RemoteWins => self.remote_wins(c, kind),
            ConflictPolicy::NewestWins => {
                let (lm, rm) = (c.l().last_modified, c.r().modified_time);
                if lm > rm {
                    self.local_wins(c, kind)
                } else if lm < rm {
                    self.remote_wins(c, kind)
                } else {
                    self.keep_both_two_way(c, kind)
                }
            }
            ConflictPolicy::Ask => self.conflict(&c.path, kind, ConflictResolution::Pending, None),
        }
    }

    fn local_wins(&mut self, c: &FileCase, kind: ConflictKind) {
        self.add(Self::upload(c, Some(c.r().clone())));
        self.conflict(&c.path, kind, ConflictResolution::LocalWon, None);
    }

    fn remote_wins(&mut self, c: &FileCase, kind: ConflictKind) {
        self.add(Self::download(c, Some(c.l().clone())));
        self.conflict(&c.path, kind, ConflictResolution::RemoteWon, None);
    }

    /// The Drive version becomes the conflict copy; the local file keeps its name (other apps may hold it open).
    fn keep_both_two_way(&mut self, c: &FileCase, kind: ConflictKind) {
        let copy = self.namer.conflict_path(&c.path);
        self.add(SyncAction::MoveRemote {
            path: copy.clone(),
            from: c.path.clone(),
            remote: c.r().clone(),
            reason: MoveReason::ConflictCopy,
        });
        self.add(Self::upload(c, None));
        self.add(SyncAction::Download {
            path: copy.clone(),
            remote: c.r().with_path(copy.clone()),
            replaces: None,
        });
        self.conflict(&c.path, kind, ConflictResolution::KeptBoth, Some(copy));
    }

    /// One-way pair whose destination diverged from the source. The destination version is kept under a
    /// conflict name on the destination side only, then the source version is copied to the original path.
    fn destination_changed(&mut self, c: &FileCase) {
        if c.same_content() {
            self.add(SyncAction::Link {
                path: c.path.clone(),
                local: c.l().clone(),
                remote: c.r().clone(),
            });
            return;
        }
        let source_modified = if self.direction == SyncDirection::UploadOnly {
            c.ls
        } else {
            c.rs
        };
        let kind = if c.base.is_none() {
            ConflictKind::BothNew
        } else if source_modified == Change::Modified {
            ConflictKind::BothModified
        } else {
            ConflictKind::DestinationModified
        };
        if self.policy_for(&c.path) == ConflictPolicy::Ask {
            self.conflict(&c.path, kind, ConflictResolution::Pending, None);
            return;
        }
        let copy = self.namer.conflict_path(&c.path);
        if self.direction == SyncDirection::UploadOnly {
            self.add(SyncAction::MoveRemote {
                path: copy.clone(),
                from: c.path.clone(),
                remote: c.r().clone(),
                reason: MoveReason::ConflictCopy,
            });
            self.add(Self::upload(c, None));
        } else {
            self.add(SyncAction::MoveLocal {
                path: copy.clone(),
                from: c.path.clone(),
                local: c.l().clone(),
                reason: MoveReason::ConflictCopy,
                remote: None,
            });
            self.add(Self::download(c, None));
        }
        self.conflict(&c.path, kind, ConflictResolution::KeptBoth, Some(copy));
    }

    // ---- Folders (existence only, deepest first) ----

    fn plan_folders(&mut self, mut paths: Vec<RelPath>) {
        paths.sort_by(|a, b| b.depth().cmp(&a.depth()).then_with(|| a.cmp(b)));
        for path in paths {
            let l = self.local_by_path.get(&path).cloned();
            let r = self.remote_by_path.get(&path).cloned();
            let b = self.base_by_path.contains_key(&path);
            match (l, r) {
                (Some(l), Some(r)) => {
                    if !b {
                        self.add(SyncAction::Link {
                            path,
                            local: l,
                            remote: r,
                        });
                    }
                }
                (Some(_), None) if !b => {
                    if self.uploads_allowed {
                        self.add(SyncAction::CreateRemoteFolder { path });
                    }
                }
                (None, Some(_)) if !b => {
                    if self.downloads_allowed {
                        self.add(SyncAction::CreateLocalFolder { path });
                    }
                }
                (Some(l), None) => self.remote_folder_gone(path, l),
                (None, Some(r)) => self.local_folder_gone(path, r),
                (None, None) => self.add(SyncAction::ForgetBase { path }),
            }
        }
    }

    fn remote_folder_gone(&mut self, path: RelPath, local: LocalEntry) {
        let propagate = self.downloads_allowed
            && (self.direction == SyncDirection::TwoWay || self.settings.mirror_deletions);
        if propagate && !self.local_after.has_descendants(&path) {
            self.add(SyncAction::RecycleLocal { path, local });
        } else if self.uploads_allowed {
            self.add(SyncAction::CreateRemoteFolder { path });
        } else {
            self.add(SyncAction::ForgetBase { path });
        }
    }

    fn local_folder_gone(&mut self, path: RelPath, remote: RemoteEntry) {
        let propagate = self.uploads_allowed
            && (self.direction == SyncDirection::TwoWay || self.settings.mirror_deletions);
        if propagate && !self.remote_after.has_descendants(&path) {
            self.add(SyncAction::TrashRemote { path, remote });
        } else if self.downloads_allowed {
            self.add(SyncAction::CreateLocalFolder { path });
        } else {
            self.add(SyncAction::ForgetBase { path });
        }
    }

    // ---- Bookkeeping ----

    fn add(&mut self, action: SyncAction) {
        match &action {
            SyncAction::CreateLocalFolder { path } => self.local_after.add(path),
            SyncAction::CreateRemoteFolder { path } => self.remote_after.add(path),
            SyncAction::Upload { path, .. } => self.remote_after.add(path),
            SyncAction::Download { path, .. } => self.local_after.add(path),
            SyncAction::TrashRemote { path, .. } => self.remote_after.remove(path),
            SyncAction::RecycleLocal { path, .. } => self.local_after.remove(path),
            SyncAction::MoveLocal { path, from, .. } => {
                self.local_after.remove(from);
                self.local_after.add(path);
            }
            SyncAction::MoveRemote {
                path, from, reason, ..
            } => {
                // A renamed duplicate leaves the primary file at `from`.
                if *reason != MoveReason::DuplicateRename {
                    self.remote_after.remove(from);
                }
                self.remote_after.add(path);
            }
            SyncAction::Link { .. } | SyncAction::ForgetBase { .. } => {}
        }
        self.actions.push(action);
    }
}

fn single<T>(items: &[T]) -> Option<&T> {
    if items.len() == 1 {
        items.first()
    } else {
        None
    }
}

/// The primary Drive entry at a path with several entries: the base's file, else by kind and lowest id.
fn choose_primary(group: &[RemoteEntry], base: Option<&BaseEntry>) -> usize {
    if group.len() == 1 {
        return 0;
    }
    if let Some(id) = base.and_then(|b| b.remote_file_id.as_ref())
        && let Some(i) = group.iter().position(|e| &e.file_id == id && !e.is_folder)
    {
        return i;
    }
    let want_folder = base.is_none_or(|b| b.is_folder);
    let mut order: Vec<usize> = (0..group.len()).collect();
    order.sort_by(|&a, &b| {
        let ka = group[a].is_folder != want_folder;
        let kb = group[b].is_folder != want_folder;
        ka.cmp(&kb)
            .then_with(|| utf16_cmp(&group[a].file_id, &group[b].file_id))
    });
    order[0]
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Phase {
    CreateFolders,
    Moves,
    Uploads,
    Downloads,
    Bookkeeping,
    Deletes,
}

fn phase(action: &SyncAction) -> Phase {
    match action {
        SyncAction::CreateLocalFolder { .. } | SyncAction::CreateRemoteFolder { .. } => {
            Phase::CreateFolders
        }
        SyncAction::MoveLocal { .. } | SyncAction::MoveRemote { .. } => Phase::Moves,
        SyncAction::Upload { .. } => Phase::Uploads,
        SyncAction::Download { .. } => Phase::Downloads,
        SyncAction::Link { .. } | SyncAction::ForgetBase { .. } => Phase::Bookkeeping,
        SyncAction::TrashRemote { .. } | SyncAction::RecycleLocal { .. } => Phase::Deletes,
    }
}

/// Creates parents first; deletes children first; stable by path otherwise.
fn action_order(a: &SyncAction, b: &SyncAction) -> std::cmp::Ordering {
    let (pa, pb) = (phase(a), phase(b));
    let depth = |x: &SyncAction, p: &Phase| {
        if *p == Phase::Deletes {
            -(x.path().depth() as i64)
        } else {
            0
        }
    };
    pa.cmp(&pb)
        .then_with(|| depth(a, &pa).cmp(&depth(b, &pb)))
        .then_with(|| a.path().cmp(b.path()))
}
