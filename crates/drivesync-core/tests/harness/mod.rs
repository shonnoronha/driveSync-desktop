//! End-to-end harness, a copy of the phone engine's `EngineHarness.kt`: one device = one pair (local tree + base)
//! syncing against a Drive folder that several devices may share. Every store operation is recorded so tests can
//! assert which side was written.
#![allow(dead_code)]

use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex};

pub use drivesync_core::engine::no_progress;
pub use drivesync_core::plan::*;
pub use drivesync_core::testing::*;
pub use drivesync_core::*;

pub const LOCAL_WRITES: [LocalOp; 6] = [
    LocalOp::WriteTemp,
    LocalOp::CommitTemp,
    LocalOp::DeleteTemp,
    LocalOp::CreateFolder,
    LocalOp::Move,
    LocalOp::Recycle,
];
pub const REMOTE_WRITES: [RemoteOp; 4] = [
    RemoteOp::CreateFolder,
    RemoteOp::Upload,
    RemoteOp::Move,
    RemoteOp::Trash,
];

pub type UserHook<O> = Box<dyn FnMut(O, Option<&RelPath>) -> StoreResult<()> + Send>;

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

pub fn copy_of(raw: &str) -> String {
    let p = RelPath::of(raw);
    let name = p.name().to_string();
    let (stem, ext) = match name.rfind('.') {
        Some(dot) if dot > 0 => (name[..dot].to_string(), name[dot..].to_string()),
        _ => (name.clone(), String::new()),
    };
    p.sibling(&format!("{stem} (conflict 2026-11-12 14-30 Pixel){ext}"))
        .to_string()
}

pub fn killed() -> StoreResult<()> {
    Err(StoreError::cancelled())
}

pub fn fail(msg: &str) -> StoreResult<()> {
    Err(StoreError::io(msg))
}

/// A hook that runs `block` the first time `op` hits `path`.
pub fn once<O: PartialEq + Copy + Send + 'static>(
    op: O,
    path: &str,
    mut block: impl FnMut() -> StoreResult<()> + Send + 'static,
) -> UserHook<O> {
    let path = path.to_string();
    let mut fired = false;
    Box::new(move |o, p| {
        if !fired && o == op && p.is_some_and(|p| p.as_str() == path) {
            fired = true;
            return block();
        }
        Ok(())
    })
}

pub struct Phone {
    pub remote: Arc<FakeRemoteStore>,
    pub local: Arc<FakeLocalStore>,
    pub base: Arc<InMemoryBaseStore>,
    engine: SyncEngine,
    pub local_ops: Arc<Mutex<Vec<(LocalOp, Option<String>)>>>,
    pub remote_ops: Arc<Mutex<Vec<(RemoteOp, Option<String>)>>>,
    on_local: Arc<Mutex<Option<UserHook<LocalOp>>>>,
    on_remote: Arc<Mutex<Option<UserHook<RemoteOp>>>>,
}

impl Phone {
    pub fn new() -> Self {
        Self::with(Arc::new(FakeRemoteStore::default()), 1_000_000)
    }

    pub fn with(remote: Arc<FakeRemoteStore>, local_start: i64) -> Self {
        let local = Arc::new(FakeLocalStore::new(local_start));
        let base = Arc::new(InMemoryBaseStore::default());
        let engine = SyncEngine::new(local.clone(), remote.clone(), base.clone());
        Phone {
            remote,
            local,
            base,
            engine,
            local_ops: Arc::default(),
            remote_ops: Arc::default(),
            on_local: Arc::default(),
            on_remote: Arc::default(),
        }
    }

    pub fn on_local(&self, hook: UserHook<LocalOp>) {
        *self.on_local.lock().unwrap() = Some(hook);
    }

    pub fn on_remote(&self, hook: UserHook<RemoteOp>) {
        *self.on_remote.lock().unwrap() = Some(hook);
    }

    pub fn sync_with(
        &self,
        settings: PairSettings,
        confirm: bool,
    ) -> Result<SyncOutcome, RunError> {
        self.local_ops.lock().unwrap().clear();
        self.remote_ops.lock().unwrap().clear();
        let (ops, user) = (self.local_ops.clone(), self.on_local.clone());
        self.local.set_hook(Some(Box::new(move |op, p| {
            ops.lock().unwrap().push((op, p.map(|p| p.to_string())));
            match user.lock().unwrap().as_mut() {
                Some(h) => h(op, p),
                None => Ok(()),
            }
        })));
        // Installed per run because devices may share one Drive.
        let (ops, user) = (self.remote_ops.clone(), self.on_remote.clone());
        self.remote.set_hook(Some(Box::new(move |op, p| {
            ops.lock().unwrap().push((op, p.map(|p| p.to_string())));
            match user.lock().unwrap().as_mut() {
                Some(h) => h(op, p),
                None => Ok(()),
            }
        })));
        let options = RunOptions {
            deletions_confirmed: confirm,
            ..RunOptions::default()
        };
        self.engine
            .sync(settings, test_stamp(), options, &no_progress)
    }

    pub fn sync(&self) -> SyncOutcome {
        self.sync_with(PairSettings::default(), false)
            .expect("run failed")
    }

    /// Runs a sync that must complete and returns its plan and report.
    pub fn run_s(&self, settings: PairSettings) -> (SyncPlan, ExecutionReport) {
        match self.sync_with(settings, false).expect("run failed") {
            SyncOutcome::Completed { plan, report } => (plan, report),
            other => panic!("expected Completed, got {other:?}"),
        }
    }

    pub fn run(&self) -> (SyncPlan, ExecutionReport) {
        self.run_s(PairSettings::default())
    }

    /// Runs a sync where every action must succeed.
    pub fn run_clean_s(&self, settings: PairSettings) -> (SyncPlan, ExecutionReport) {
        let (plan, report) = self.run_s(settings);
        let not_done: Vec<&ActionResult> = report
            .results
            .iter()
            .filter(|r| r.outcome != ActionOutcome::Done)
            .collect();
        assert!(not_done.is_empty(), "not done: {not_done:?}");
        (plan, report)
    }

    pub fn run_clean(&self) -> (SyncPlan, ExecutionReport) {
        self.run_clean_s(PairSettings::default())
    }

    /// Runs a sync that must be killed (a hook returned `killed()`).
    pub fn crash(&self) {
        match self.sync_with(PairSettings::default(), false) {
            Err(RunError::Store(e)) if e.is_cancelled() => {}
            other => panic!("expected a killed run, got {other:?}"),
        }
    }

    /// Process restart: a fresh engine on the same persistent stores, no hooks.
    pub fn restart(&mut self) {
        *self.on_local.lock().unwrap() = None;
        *self.on_remote.lock().unwrap() = None;
        self.base.set_before_commit(None);
        self.engine = SyncEngine::new(self.local.clone(), self.remote.clone(), self.base.clone());
    }

    /// Rule 2: once synced, the next run plans nothing and writes nothing.
    pub fn assert_converged_s(&self, settings: PairSettings) {
        let (plan, _) = self.run_s(settings);
        assert_eq!(plan.actions, vec![], "second run must be empty");
        assert_eq!(plan.conflicts, vec![]);
        assert_eq!(self.writes(), Vec::<String>::new());
        self.assert_no_temp_files();
    }

    pub fn assert_converged(&self) {
        self.assert_converged_s(PairSettings::default())
    }

    /// Two-way: both sides hold exactly the same files and folders, without Drive duplicates.
    pub fn assert_mirrored(&self) {
        self.assert_no_duplicates();
        let remote: BTreeMap<String, String> = self
            .remote
            .files()
            .into_iter()
            .map(|(k, mut v)| (k, v.remove(0)))
            .collect();
        assert_eq!(self.local.files(), remote);
        assert_eq!(self.local.folders(), self.remote.folders());
    }

    pub fn assert_no_duplicates(&self) {
        let dupes: Vec<(String, Vec<String>)> = self
            .remote
            .files()
            .into_iter()
            .filter(|(_, v)| v.len() > 1)
            .collect();
        assert!(dupes.is_empty(), "Drive duplicates: {dupes:?}");
    }

    pub fn assert_no_temp_files(&self) {
        assert_eq!(self.local.temp_files(), HashSet::new());
    }

    pub fn writes(&self) -> Vec<String> {
        let mut out: Vec<String> = self
            .local_ops
            .lock()
            .unwrap()
            .iter()
            .filter(|(op, _)| LOCAL_WRITES.contains(op))
            .map(|(op, p)| format!("local {op:?} {}", p.clone().unwrap_or_default()))
            .collect();
        out.extend(
            self.remote_ops
                .lock()
                .unwrap()
                .iter()
                .filter(|(op, _)| REMOTE_WRITES.contains(op))
                .map(|(op, p)| format!("drive {op:?} {}", p.clone().unwrap_or_default())),
        );
        out
    }

    pub fn transfers_of(&self, path: &str) -> Vec<RemoteOp> {
        self.remote_ops
            .lock()
            .unwrap()
            .iter()
            .filter(|(op, p)| {
                p.as_deref() == Some(path) && matches!(op, RemoteOp::Upload | RemoteOp::Download)
            })
            .map(|(op, _)| *op)
            .collect()
    }

    pub fn no_transfers(&self) {
        let transfers: Vec<_> = self
            .remote_ops
            .lock()
            .unwrap()
            .iter()
            .filter(|(op, _)| matches!(op, RemoteOp::Upload | RemoteOp::Download))
            .cloned()
            .collect();
        assert_eq!(transfers, vec![]);
        assert!(
            !self
                .local_ops
                .lock()
                .unwrap()
                .iter()
                .any(|(op, _)| *op == LocalOp::WriteTemp)
        );
    }

    pub fn local_writes(&self) -> usize {
        self.local_ops
            .lock()
            .unwrap()
            .iter()
            .filter(|(op, _)| LOCAL_WRITES.contains(op))
            .count()
    }

    pub fn remote_writes(&self) -> usize {
        self.remote_ops
            .lock()
            .unwrap()
            .iter()
            .filter(|(op, _)| REMOTE_WRITES.contains(op))
            .count()
    }

    /// Kills the process right before the base commit that records `path`.
    pub fn kill_before_commit_of(&self, path: &str) {
        let path = path.to_string();
        let mut fired = false;
        self.base.set_before_commit(Some(Box::new(move |updates| {
            if !fired
                && updates
                    .iter()
                    .any(|u| matches!(u, BaseUpdate::Put(e) if e.path.as_str() == path))
            {
                fired = true;
                return killed();
            }
            Ok(())
        })));
    }
}

impl Default for Phone {
    fn default() -> Self {
        Self::new()
    }
}

/// A device whose files are all synced (plus an anchor file, so deleting one file never looks "suddenly empty").
pub fn synced_phone(files: &[(&str, &str)], anchor: bool) -> Phone {
    let p = Phone::new();
    for (path, content) in files {
        p.local.write(path, content);
    }
    if anchor {
        p.local.write("anchor.txt", "anchor");
    }
    p.run_clean();
    p
}

/// The outcome of the single action of kind `kind` at `path`.
pub fn outcome_of(report: &ExecutionReport, kind: &str, path: &str) -> ActionOutcome {
    let found: Vec<&ActionResult> = report
        .results
        .iter()
        .filter(|r| r.action.kind() == kind && r.action.path().as_str() == path)
        .collect();
    assert_eq!(
        found.len(),
        1,
        "expected one {kind} at {path}: {:?}",
        report.results
    );
    found[0].outcome.clone()
}

pub fn is_replan(o: &ActionOutcome) -> bool {
    matches!(o, ActionOutcome::Replan(_))
}
pub fn is_failed(o: &ActionOutcome) -> bool {
    matches!(o, ActionOutcome::Failed(_))
}
pub fn is_skipped(o: &ActionOutcome) -> bool {
    matches!(o, ActionOutcome::Skipped(_))
}

pub fn map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

pub fn map_owned(pairs: Vec<(String, &str)>) -> BTreeMap<String, String> {
    pairs.into_iter().map(|(k, v)| (k, v.to_string())).collect()
}

pub fn set(items: &[&str]) -> HashSet<String> {
    items.iter().map(|s| s.to_string()).collect()
}
