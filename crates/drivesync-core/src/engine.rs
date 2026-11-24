//! Running one pair: the executor (one action at a time, checkpointed, failures isolated) and the engine
//! pipeline around it (scan → lazy hash → plan → execute → commit).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use crate::model::{
    BaseEntry, BaseSnapshot, ConflictPolicy, LocalEntry, PairSettings, RelPath, RemoteEntry,
    Snapshot,
};
use crate::plan::{
    self, ConflictStamp, MoveReason, PauseReason, PlanInput, PlanResult, SyncAction, SyncPlan,
    TEMP_SUFFIX, local_paths_needing_hash, temp_path_for,
};
use crate::store::{BaseStore, BaseUpdate, LocalStore, RemoteStore, StoreError, StoreResult};

/// Where a sync run is, for progress bars and notifications.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncProgress {
    /// Scanning both sides and planning; the amount of work is not known yet.
    Checking,
    /// `done` of `total` file operations finished (succeeded, failed or skipped).
    Transferring { done: usize, total: usize },
}

impl SyncProgress {
    /// Base bookkeeping moves no file, so it is not counted as work the user waits for.
    pub fn counts(action: &SyncAction) -> bool {
        !matches!(
            action,
            SyncAction::Link { .. } | SyncAction::ForgetBase { .. }
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActionOutcome {
    Done,
    /// The world changed since the scan; the next run re-plans this path (usually into a conflict).
    Replan(String),
    Failed(String),
    /// Not attempted because an earlier action on an overlapping path did not complete.
    Skipped(RelPath),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionResult {
    pub action: SyncAction,
    pub outcome: ActionOutcome,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ExecutionReport {
    pub results: Vec<ActionResult>,
}

impl ExecutionReport {
    pub fn all_done(&self) -> bool {
        self.results
            .iter()
            .all(|r| r.outcome == ActionOutcome::Done)
    }

    pub fn failures(&self) -> impl Iterator<Item = &ActionResult> {
        self.results
            .iter()
            .filter(|r| matches!(r.outcome, ActionOutcome::Failed(_)))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum SyncOutcome {
    Paused(PauseReason),
    NeedsDeleteConfirmation {
        delete_count: usize,
        pair_file_count: usize,
    },
    Completed {
        plan: SyncPlan,
        report: ExecutionReport,
    },
}

/// Why a whole run stopped (as opposed to one file failing).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunError {
    Store(StoreError),
    /// The planner refused to produce an unsafe plan. A bug; never expected.
    Invariant(String),
}

impl std::fmt::Display for RunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RunError::Store(e) => write!(f, "{e}"),
            RunError::Invariant(m) => write!(f, "{m}"),
        }
    }
}

impl std::error::Error for RunError {}

impl From<StoreError> for RunError {
    fn from(e: StoreError) -> Self {
        RunError::Store(e)
    }
}

pub type ProgressFn<'a> = &'a (dyn Fn(SyncProgress) + Sync);

/// Runs a [`SyncPlan`] action by action. Each action:
/// - re-checks the state the planner saw and returns `Replan` if it changed (rule 4);
/// - commits its base update right after the transfer, before the next action (rule 2, checkpointing);
/// - fails on its own without stopping unrelated actions (FR-S9). Later actions that touch a failed path (or a
///   folder above/below it) are skipped, so a half-done keep-both never overwrites anything.
///
/// Uploads abort if the local file changes while reading (rule 5); downloads go temp → verify → rename (rule 6);
/// deletes are trash/recycle only (rule 10). Only cancellation stops the whole run.
pub struct SyncExecutor {
    local: Arc<dyn LocalStore>,
    remote: Arc<dyn RemoteStore>,
    base_store: Arc<dyn BaseStore>,
}

impl SyncExecutor {
    pub fn new(
        local: Arc<dyn LocalStore>,
        remote: Arc<dyn RemoteStore>,
        base_store: Arc<dyn BaseStore>,
    ) -> Self {
        SyncExecutor {
            local,
            remote,
            base_store,
        }
    }

    pub fn execute(
        &self,
        plan: &SyncPlan,
        base: Option<&BaseSnapshot>,
        progress: ProgressFn<'_>,
    ) -> StoreResult<ExecutionReport> {
        let base_by_path: HashMap<RelPath, BaseEntry> = base
            .map(|b| {
                b.entries
                    .iter()
                    .map(|e| (e.path.clone(), e.clone()))
                    .collect()
            })
            .unwrap_or_default();
        let mut blocked: Vec<RelPath> = Vec::new();
        let total = plan
            .actions
            .iter()
            .filter(|a| SyncProgress::counts(a))
            .count();
        let mut done = 0;
        progress(SyncProgress::Transferring { done, total });
        let mut results = Vec::with_capacity(plan.actions.len());
        for action in &plan.actions {
            let touched = action.touched_paths();
            let blocker = blocked
                .iter()
                .find(|b| touched.iter().any(|t| t.overlaps(b)))
                .cloned();
            let outcome = match blocker {
                Some(b) => ActionOutcome::Skipped(b),
                None => match self.perform(action, &base_by_path) {
                    Ok(outcome) => outcome,
                    Err(e) if e.is_cancelled() => return Err(e),
                    Err(e) => ActionOutcome::Failed(e.message),
                },
            };
            if outcome != ActionOutcome::Done {
                blocked.extend(touched);
            }
            if SyncProgress::counts(action) {
                done += 1;
                progress(SyncProgress::Transferring { done, total });
            }
            results.push(ActionResult {
                action: action.clone(),
                outcome,
            });
        }
        Ok(ExecutionReport { results })
    }

    fn perform(
        &self,
        action: &SyncAction,
        base: &HashMap<RelPath, BaseEntry>,
    ) -> StoreResult<ActionOutcome> {
        match action {
            SyncAction::CreateRemoteFolder { path } => self.create_remote_folder(path),
            SyncAction::CreateLocalFolder { path } => self.create_local_folder(path),
            SyncAction::MoveRemote {
                path,
                from,
                remote,
                reason,
            } => self.move_remote(path, from, remote, *reason, base),
            SyncAction::MoveLocal {
                path,
                from,
                local,
                reason,
                remote,
            } => self.move_local(path, from, local, *reason, remote.as_ref(), base),
            SyncAction::Upload {
                path,
                local,
                replaces,
            } => self.upload(path, local, replaces.as_ref()),
            SyncAction::Download {
                path,
                remote,
                replaces,
            } => self.download(path, remote, replaces.as_ref(), base),
            SyncAction::Link {
                path,
                local,
                remote,
            } => self.link(path, local, remote, base),
            SyncAction::ForgetBase { path } => self.commit(&[BaseUpdate::Remove(path.clone())]),
            SyncAction::TrashRemote { path, remote } => self.trash_remote(path, remote),
            SyncAction::RecycleLocal { path, local } => self.recycle_local(path, local),
        }
    }

    // ---- Folders ----

    fn create_remote_folder(&self, path: &RelPath) -> StoreResult<ActionOutcome> {
        let existing = self.remote.lookup(path)?;
        if existing.iter().any(|e| !e.is_folder) {
            return Ok(ActionOutcome::Replan(format!(
                "a Drive file appeared at {path}"
            )));
        }
        // Idempotent (FR-S10): reuse a folder created by an interrupted earlier run.
        let folder = match existing.into_iter().next() {
            Some(f) => f,
            None => self.remote.create_folder(path)?,
        };
        self.commit(&[BaseUpdate::Put(BaseEntry::folder(
            path.clone(),
            Some(folder.file_id),
        ))])
    }

    fn create_local_folder(&self, path: &RelPath) -> StoreResult<ActionOutcome> {
        if let Some(existing) = self.local.stat(path)?
            && !existing.is_folder
        {
            return Ok(ActionOutcome::Replan(format!(
                "a local file appeared at {path}"
            )));
        }
        self.local.create_folder(path)?;
        let remote_folder = self.remote.lookup(path)?.into_iter().find(|e| e.is_folder);
        self.commit(&[BaseUpdate::Put(BaseEntry::folder(
            path.clone(),
            remote_folder.map(|f| f.file_id),
        ))])
    }

    // ---- Moves ----

    fn move_remote(
        &self,
        path: &RelPath,
        from: &RelPath,
        planned: &RemoteEntry,
        reason: MoveReason,
        base: &HashMap<RelPath, BaseEntry>,
    ) -> StoreResult<ActionOutcome> {
        match self.remote.stat(&planned.file_id)? {
            Some(current) if current.matches(planned) => {}
            _ => return Ok(ActionOutcome::Replan("Drive file changed".into())),
        }
        if !self.remote.lookup(path)?.is_empty() {
            return Ok(ActionOutcome::Replan(format!("{path} is taken on Drive")));
        }
        let moved = self.remote.move_to(&planned.file_id, path)?;
        if reason != MoveReason::DetectedMove {
            return Ok(ActionOutcome::Done);
        }
        // The user moved the file locally; the base entry follows it.
        let remove = BaseUpdate::Remove(from.clone());
        let Some(old) = base.get(from) else {
            return self.commit(&[remove]);
        };
        let Some(local_now) = self.local.stat(path)? else {
            return self.commit(&[remove]);
        };
        let entry = BaseEntry {
            path: path.clone(),
            local_size: local_now.size,
            local_last_modified: local_now.last_modified,
            remote_file_id: Some(moved.file_id),
            remote_version: moved.version,
            ..old.clone()
        };
        self.commit(&[remove, BaseUpdate::Put(entry)])
    }

    fn move_local(
        &self,
        path: &RelPath,
        from: &RelPath,
        planned: &LocalEntry,
        reason: MoveReason,
        remote: Option<&RemoteEntry>,
        base: &HashMap<RelPath, BaseEntry>,
    ) -> StoreResult<ActionOutcome> {
        match self.local.stat(from)? {
            Some(current) if current.matches(planned) => {}
            _ => return Ok(ActionOutcome::Replan("local file changed".into())),
        }
        if self.local.stat(path)?.is_some() {
            return Ok(ActionOutcome::Replan(format!("{path} is taken locally")));
        }
        let moved = self.local.move_to(from, path)?;
        if reason != MoveReason::DetectedMove {
            return Ok(ActionOutcome::Done);
        }
        let remove = BaseUpdate::Remove(from.clone());
        let Some(old) = base.get(from) else {
            return self.commit(&[remove]);
        };
        let entry = BaseEntry {
            path: path.clone(),
            local_size: moved.size,
            local_last_modified: moved.last_modified,
            remote_file_id: remote
                .map(|r| r.file_id.clone())
                .or_else(|| old.remote_file_id.clone()),
            remote_version: remote.map(|r| r.version).unwrap_or(old.remote_version),
            ..old.clone()
        };
        self.commit(&[remove, BaseUpdate::Put(entry)])
    }

    // ---- Transfers ----

    fn upload(
        &self,
        path: &RelPath,
        planned: &LocalEntry,
        replaces: Option<&RemoteEntry>,
    ) -> StoreResult<ActionOutcome> {
        match self.local.stat(path)? {
            Some(now) if now.matches(planned) => {}
            _ => {
                return Ok(ActionOutcome::Replan(
                    "local file changed since scan".into(),
                ));
            }
        }
        if let Some(outcome) = self.recheck_upload_target(path, replaces)? {
            return Ok(outcome);
        }

        let mut reader = self.local.open(path)?;
        let local = &self.local;
        let mut verify =
            || -> StoreResult<bool> { Ok(local.stat(path)?.is_some_and(|e| e.matches(planned))) };
        let uploaded = self.remote.upload(
            path,
            replaces.map(|r| r.file_id.as_str()),
            planned.last_modified,
            &mut reader,
            &mut verify,
        )?;
        let Some(uploaded) = uploaded else {
            return Ok(ActionOutcome::Replan(
                "local file changed during upload".into(),
            ));
        };
        if let (Some(p), Some(u)) = (&planned.md5, &uploaded.md5)
            && p != u
        {
            return Ok(ActionOutcome::Failed(
                "uploaded content does not match the local file".into(),
            ));
        }
        self.commit(&[BaseUpdate::Put(BaseEntry {
            path: path.clone(),
            is_folder: false,
            md5: uploaded.md5.clone().or_else(|| planned.md5.clone()),
            local_size: planned.size,
            local_last_modified: planned.last_modified,
            remote_file_id: Some(uploaded.file_id),
            remote_version: uploaded.version,
        })])
    }

    fn recheck_upload_target(
        &self,
        path: &RelPath,
        replaces: Option<&RemoteEntry>,
    ) -> StoreResult<Option<ActionOutcome>> {
        Ok(match replaces {
            None => {
                let occupied = self
                    .remote
                    .lookup(path)?
                    .iter()
                    .any(|e| !e.is_google_native());
                occupied.then(|| ActionOutcome::Replan(format!("a Drive file appeared at {path}")))
            }
            Some(r) => match self.remote.stat(&r.file_id)? {
                Some(current) if current.matches(r) => None,
                _ => Some(ActionOutcome::Replan(
                    "Drive file changed since scan".into(),
                )),
            },
        })
    }

    fn download(
        &self,
        path: &RelPath,
        planned: &RemoteEntry,
        replaces: Option<&LocalEntry>,
        base: &HashMap<RelPath, BaseEntry>,
    ) -> StoreResult<ActionOutcome> {
        let current = match self.remote.stat(&planned.file_id)? {
            Some(c) if c.matches(planned) => c,
            _ => {
                return Ok(ActionOutcome::Replan(
                    "Drive file changed since scan".into(),
                ));
            }
        };

        let temp = temp_path_for(path);
        let remote = &self.remote;
        let mut write = |sink: &mut dyn std::io::Write| remote.download(&planned.file_id, sink);
        let written = match self.local.write_temp(&temp, &mut write) {
            Ok(w) => w,
            // A killed run leaves the temp file; the next run deletes it.
            Err(e) if e.is_cancelled() => return Err(e),
            Err(e) => {
                let _ = self.local.delete_temp(&temp);
                return Err(e);
            }
        };
        if let Some(failed) = self.verify_temp(&temp, &written, &current)? {
            self.local.delete_temp(&temp)?;
            return Ok(failed);
        }

        let local_now = self.local.stat(path)?;
        let local_unchanged = match replaces {
            None => local_now.is_none(),
            Some(expected) => local_now.is_some_and(|n| n.matches(expected)),
        };
        if !local_unchanged {
            self.local.delete_temp(&temp)?;
            return Ok(ActionOutcome::Replan(
                "local file changed since scan".into(),
            ));
        }

        // Keep a local version that was never synced (e.g. REMOTE_WINS overwrote local edits).
        let recycle_existing = replaces.is_some_and(|e| !e.matches_base(base.get(path)));
        let committed = self.local.commit_temp(&temp, path, recycle_existing)?;
        self.commit(&[BaseUpdate::Put(BaseEntry {
            path: path.clone(),
            is_folder: false,
            md5: current.md5.clone(),
            local_size: committed.size,
            local_last_modified: committed.last_modified,
            remote_file_id: Some(current.file_id.clone()),
            remote_version: current.version,
        })])
    }

    /// Rule 6: the temp file must have the expected size and MD5 before it may replace anything.
    fn verify_temp(
        &self,
        temp: &RelPath,
        written: &LocalEntry,
        expected: &RemoteEntry,
    ) -> StoreResult<Option<ActionOutcome>> {
        if written.size != expected.size {
            return Ok(Some(ActionOutcome::Failed(format!(
                "downloaded {} bytes, expected {}",
                written.size, expected.size
            ))));
        }
        let Some(md5) = &expected.md5 else {
            return Ok(None);
        };
        Ok(if &self.local.md5(temp)? == md5 {
            None
        } else {
            Some(ActionOutcome::Failed(
                "downloaded file failed MD5 check".into(),
            ))
        })
    }

    // ---- Bookkeeping ----

    fn link(
        &self,
        path: &RelPath,
        l: &LocalEntry,
        r: &RemoteEntry,
        base: &HashMap<RelPath, BaseEntry>,
    ) -> StoreResult<ActionOutcome> {
        let entry = if l.is_folder {
            BaseEntry::folder(path.clone(), Some(r.file_id.clone()))
        } else {
            BaseEntry {
                path: path.clone(),
                is_folder: false,
                md5: r
                    .md5
                    .clone()
                    .or_else(|| l.md5.clone())
                    .or_else(|| base.get(path).and_then(|b| b.md5.clone())),
                local_size: l.size,
                local_last_modified: l.last_modified,
                remote_file_id: Some(r.file_id.clone()),
                remote_version: r.version,
            }
        };
        self.commit(&[BaseUpdate::Put(entry)])
    }

    // ---- Deletes (trash / recycle only) ----

    fn trash_remote(&self, path: &RelPath, planned: &RemoteEntry) -> StoreResult<ActionOutcome> {
        let Some(current) = self.remote.stat(&planned.file_id)? else {
            return self.commit(&[BaseUpdate::Remove(path.clone())]);
        };
        if !current.matches(planned) {
            return Ok(ActionOutcome::Replan(
                "Drive file changed since scan".into(),
            ));
        }
        self.remote.trash(&current.file_id)?;
        self.commit(&[BaseUpdate::Remove(path.clone())])
    }

    fn recycle_local(&self, path: &RelPath, planned: &LocalEntry) -> StoreResult<ActionOutcome> {
        let Some(current) = self.local.stat(path)? else {
            return self.commit(&[BaseUpdate::Remove(path.clone())]);
        };
        if !current.matches(planned) {
            return Ok(ActionOutcome::Replan(
                "local file changed since scan".into(),
            ));
        }
        self.local.recycle(path)?;
        self.commit(&[BaseUpdate::Remove(path.clone())])
    }

    fn commit(&self, updates: &[BaseUpdate]) -> StoreResult<ActionOutcome> {
        self.base_store.commit(updates)?;
        Ok(ActionOutcome::Done)
    }
}

/// One pair's sync pipeline: scan → lazy hash → plan → safety check → execute (checkpointed) → report.
/// A per-pair lock guarantees only one run at a time.
pub struct SyncEngine {
    local: Arc<dyn LocalStore>,
    remote: Arc<dyn RemoteStore>,
    base_store: Arc<dyn BaseStore>,
    lock: Mutex<()>,
}

/// One run's options besides the pair settings.
#[derive(Debug, Clone, Default)]
pub struct RunOptions {
    pub deletions_confirmed: bool,
    pub resolutions: HashMap<RelPath, ConflictPolicy>,
}

impl SyncEngine {
    pub fn new(
        local: Arc<dyn LocalStore>,
        remote: Arc<dyn RemoteStore>,
        base_store: Arc<dyn BaseStore>,
    ) -> Self {
        SyncEngine {
            local,
            remote,
            base_store,
            lock: Mutex::new(()),
        }
    }

    pub fn sync(
        &self,
        settings: PairSettings,
        stamp: ConflictStamp,
        options: RunOptions,
        progress: ProgressFn<'_>,
    ) -> Result<SyncOutcome, RunError> {
        let _guard = self.lock.lock().unwrap_or_else(|p| p.into_inner());
        progress(SyncProgress::Checking);
        let base = self.base_store.load()?;
        let remote_snapshot = self.remote.scan()?;
        let local_snapshot = self.clean_up_temp_files(self.local.scan()?)?;
        let local_snapshot = self.with_hashes(local_snapshot, &remote_snapshot, base.as_ref())?;
        let input = PlanInput {
            local: local_snapshot,
            remote: remote_snapshot,
            base: base.clone(),
            settings,
            conflict_stamp: stamp,
            deletions_confirmed: options.deletions_confirmed,
            resolutions: options.resolutions,
        };
        match plan::plan(&input).map_err(|e| RunError::Invariant(e.0))? {
            PlanResult::Paused(reason) => Ok(SyncOutcome::Paused(reason)),
            PlanResult::NeedsDeleteConfirmation {
                delete_count,
                pair_file_count,
                ..
            } => Ok(SyncOutcome::NeedsDeleteConfirmation {
                delete_count,
                pair_file_count,
            }),
            PlanResult::Ready(plan) => {
                let executor = SyncExecutor::new(
                    self.local.clone(),
                    self.remote.clone(),
                    self.base_store.clone(),
                );
                let report = executor.execute(&plan, base.as_ref(), progress)?;
                // An empty commit marks the base as existing after the first run (rule 7 then lifts).
                self.base_store.commit(&[])?;
                Ok(SyncOutcome::Completed { plan, report })
            }
        }
    }

    /// Rule 6: half-written downloads from an interrupted run are deleted on the next run.
    fn clean_up_temp_files(
        &self,
        snapshot: Snapshot<LocalEntry>,
    ) -> StoreResult<Snapshot<LocalEntry>> {
        let Snapshot::Available(entries) = snapshot else {
            return Ok(snapshot);
        };
        let (temps, rest): (Vec<LocalEntry>, Vec<LocalEntry>) = entries
            .into_iter()
            .partition(|e| !e.is_folder && e.path.name().ends_with(TEMP_SUFFIX));
        for t in &temps {
            self.local.delete_temp(&t.path)?;
        }
        Ok(Snapshot::Available(rest))
    }

    fn with_hashes(
        &self,
        local: Snapshot<LocalEntry>,
        remote: &Snapshot<RemoteEntry>,
        base: Option<&BaseSnapshot>,
    ) -> StoreResult<Snapshot<LocalEntry>> {
        let (Snapshot::Available(entries), Snapshot::Available(remote_entries)) = (&local, remote)
        else {
            return Ok(local);
        };
        let needed: HashSet<RelPath> = local_paths_needing_hash(entries, remote_entries, base);
        if needed.is_empty() {
            return Ok(local);
        }
        let mut out = Vec::with_capacity(entries.len());
        for e in entries {
            if needed.contains(&e.path) {
                out.push(LocalEntry {
                    md5: Some(self.local.md5(&e.path)?),
                    ..e.clone()
                });
            } else {
                out.push(e.clone());
            }
        }
        Ok(Snapshot::Available(out))
    }
}

/// Progress callback that ignores everything.
pub fn no_progress(_: SyncProgress) {}
