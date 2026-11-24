//! Runs one pair end to end: stores → engine → recorder, at most one run per pair at a time. Port of the phone's
//! `PairSyncRunner`, with the same error mapping.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use chrono::{Datelike, Local, Timelike};
use drivesync_core::plan::{ConflictStamp, StampTime};
use drivesync_core::*;
use drivesync_db::{Db, SqliteBaseStore, SyncPair, SyncRecorder};

/// What one pair's run means for scheduling and notifications.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunResult {
    /// Disabled or removed pair.
    Skipped,
    Completed {
        transfers: usize,
        new_conflicts: usize,
        failed: usize,
    },
    /// Paused, waiting for delete confirmation, signed out or Drive full: only the user can move it on.
    NeedsUser(String),
    /// A transient failure (network, server): try again later.
    Retry(String),
    /// The run was stopped (quit, sleep).
    Cancelled,
}

/// Builds the two sides of a pair.
pub trait SyncStores: Send + Sync {
    fn local(&self, pair: &SyncPair) -> Arc<dyn LocalStore>;
    fn remote(&self, pair: &SyncPair) -> Arc<dyn RemoteStore>;
}

pub fn stamp_now(device_name: String) -> ConflictStamp {
    let now = Local::now();
    ConflictStamp {
        time: StampTime {
            year: now.year(),
            month: now.month(),
            day: now.day(),
            hour: now.hour(),
            minute: now.minute(),
        },
        device_name,
    }
}

pub struct PairRunner {
    db: Arc<Db>,
    recorder: SyncRecorder,
    stores: Arc<dyn SyncStores>,
    locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

impl PairRunner {
    pub fn new(db: Arc<Db>, stores: Arc<dyn SyncStores>) -> Self {
        PairRunner {
            recorder: SyncRecorder::new(db.clone()),
            db,
            stores,
            locks: Mutex::default(),
        }
    }

    pub fn with_recorder(db: Arc<Db>, stores: Arc<dyn SyncStores>, recorder: SyncRecorder) -> Self {
        PairRunner {
            recorder,
            db,
            stores,
            locks: Mutex::default(),
        }
    }

    fn lock_for(&self, pair_id: &str) -> Arc<Mutex<()>> {
        self.locks
            .lock()
            .unwrap()
            .entry(pair_id.to_string())
            .or_default()
            .clone()
    }

    pub fn run(
        &self,
        pair_id: &str,
        device_name: String,
        deletions_confirmed: bool,
        progress: &(dyn Fn(SyncProgress) + Sync),
    ) -> RunResult {
        let lock = self.lock_for(pair_id);
        let _guard = lock.lock().unwrap_or_else(|p| p.into_inner());
        let pair = match self.db.pair(pair_id) {
            Ok(Some(p)) if p.enabled => p,
            Ok(_) => return RunResult::Skipped,
            Err(e) => return RunResult::Retry(e.message),
        };
        let engine = SyncEngine::new(
            self.stores.local(&pair),
            self.stores.remote(&pair),
            Arc::new(SqliteBaseStore::new(self.db.clone(), &pair.id)),
        );
        let resolutions = self.db.resolutions(&pair.id).unwrap_or_default();
        let options = RunOptions {
            deletions_confirmed,
            resolutions,
        };
        match engine.sync(pair.settings, stamp_now(device_name), options, progress) {
            Ok(outcome) => {
                if let Err(e) = self.recorder.record(&pair.id, &outcome) {
                    return RunResult::Retry(e.message);
                }
                if matches!(outcome, SyncOutcome::Completed { .. }) {
                    let _ = self.db.clear_resolutions(&pair.id);
                }
                self.to_result(&pair.id, &outcome)
            }
            Err(RunError::Store(e)) => match e.kind {
                StoreErrorKind::Cancelled => RunResult::Cancelled,
                StoreErrorKind::AuthRequired => self.needs_user(
                    &pair.id,
                    &format!("Sign in to Google again to keep syncing ({})", e.message),
                ),
                StoreErrorKind::QuotaExceeded => self.needs_user(&pair.id, &e.message),
                StoreErrorKind::Io => {
                    let _ = self.recorder.record_failure(&pair.id, &e.message, false);
                    RunResult::Retry(e.message)
                }
            },
            Err(RunError::Invariant(m)) => self.needs_user(
                &pair.id,
                &format!("The sync engine stopped to protect your files: {m}"),
            ),
        }
    }

    fn needs_user(&self, pair_id: &str, detail: &str) -> RunResult {
        let _ = self.recorder.record_failure(pair_id, detail, true);
        RunResult::NeedsUser(detail.to_string())
    }

    fn to_result(&self, pair_id: &str, outcome: &SyncOutcome) -> RunResult {
        match outcome {
            SyncOutcome::Paused(reason) => RunResult::NeedsUser(
                self.db
                    .pair(pair_id)
                    .ok()
                    .flatten()
                    .and_then(|p| p.status_detail)
                    .unwrap_or_else(|| drivesync_db::describe_pause(reason)),
            ),
            SyncOutcome::NeedsDeleteConfirmation {
                delete_count,
                pair_file_count,
            } => RunResult::NeedsUser(format!(
                "{delete_count} of {pair_file_count} files would be deleted"
            )),
            SyncOutcome::Completed { plan, report } => {
                let failed = report
                    .results
                    .iter()
                    .filter(|r| matches!(r.outcome, ActionOutcome::Failed(_)))
                    .count();
                let transfers = report
                    .results
                    .iter()
                    .filter(|r| r.outcome == ActionOutcome::Done && SyncProgress::counts(&r.action))
                    .count();
                RunResult::Completed {
                    transfers,
                    new_conflicts: plan.conflicts.len(),
                    failed,
                }
            }
        }
    }
}
