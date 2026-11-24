//! Turns the result of a sync run into the pair's status, its activity log and its conflict and skipped lists.
//! Status changes are logged once, not on every run, so a paused pair does not flood the log. Port of the
//! phone's `SyncRecorder`.

use std::sync::Arc;

use drivesync_core::plan::{
    Conflict, ConflictResolution, MoveReason, PauseReason, SyncAction, SyncPlan,
};
use drivesync_core::{ActionOutcome, ActionResult, StoreResult, SyncOutcome};

use crate::db::{ActivityKind, Db, PairStatus, StoredConflict, StoredSkip};

pub struct SyncRecorder {
    db: Arc<Db>,
    clock: Box<dyn Fn() -> i64 + Send + Sync>,
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn describe_pause(reason: &PauseReason) -> String {
    match reason {
        PauseReason::LocalUnreachable(d) => format!("The folder on this computer can't be read: {d}"),
        PauseReason::RemoteUnreachable(d) => format!("The Drive folder can't be reached: {d}"),
        PauseReason::LocalSuddenlyEmpty => {
            "The folder on this computer is suddenly empty. Nothing was deleted on Drive; check the folder, then resume or restore."
                .into()
        }
        PauseReason::RemoteSuddenlyEmpty => {
            "The Drive folder is suddenly empty. Nothing was deleted on this computer; check Drive, then resume or restore.".into()
        }
    }
}

type ActivityRow = (String, i64, ActivityKind, Option<String>, Option<String>);

impl SyncRecorder {
    pub fn new(db: Arc<Db>) -> Self {
        Self::with_clock(db, Box::new(now_ms))
    }

    pub fn with_clock(db: Arc<Db>, clock: Box<dyn Fn() -> i64 + Send + Sync>) -> Self {
        SyncRecorder { db, clock }
    }

    pub fn record(&self, pair_id: &str, outcome: &SyncOutcome) -> StoreResult<()> {
        let now = (self.clock)();
        match outcome {
            SyncOutcome::Paused(reason) => self.set_status(
                pair_id,
                PairStatus::NeedsAttention,
                &describe_pause(reason),
                ActivityKind::Paused,
            ),
            SyncOutcome::NeedsDeleteConfirmation {
                delete_count,
                pair_file_count,
            } => {
                let detail = format!("{delete_count} of {pair_file_count} files would be deleted");
                self.set_status(
                    pair_id,
                    PairStatus::WaitingForConfirmation,
                    &detail,
                    ActivityKind::WaitingForConfirmation,
                )
            }
            SyncOutcome::Completed { plan, report } => {
                let mut rows: Vec<ActivityRow> = report
                    .results
                    .iter()
                    .filter_map(|r| to_activity(pair_id, now, r))
                    .collect();
                rows.extend(conflict_rows(pair_id, plan, now));
                self.db.insert_activity(&rows)?;
                let conflicts: Vec<StoredConflict> = plan
                    .conflicts
                    .iter()
                    .map(|c| StoredConflict {
                        pair_id: pair_id.into(),
                        path: c.path.to_string(),
                        kind: c.kind,
                        resolution: c.resolution,
                        conflict_copy: c.conflict_copy.as_ref().map(|p| p.to_string()),
                        detected_at: now,
                    })
                    .collect();
                let skipped: Vec<StoredSkip> = plan
                    .skipped
                    .iter()
                    .map(|s| StoredSkip {
                        pair_id: pair_id.into(),
                        path: s.path.to_string(),
                        reason: s.reason,
                    })
                    .collect();
                self.db.replace_pair_items(pair_id, &conflicts, &skipped)?;
                let failed = report
                    .results
                    .iter()
                    .filter(|r| matches!(r.outcome, ActionOutcome::Failed(_)))
                    .count();
                if failed > 0 {
                    self.db.set_status(
                        pair_id,
                        PairStatus::Error,
                        Some(&format!(
                            "{failed} files failed; they are retried on the next run"
                        )),
                    )?;
                } else {
                    self.db.set_status(pair_id, PairStatus::Idle, None)?;
                }
                self.db.set_last_sync(pair_id, now)
            }
        }
    }

    /// A run that could not even start or finish: sign-in revoked, Drive full, network down. `needs_user` marks
    /// the pair "needs attention"; otherwise the pair keeps its status and the next run retries.
    pub fn record_failure(
        &self,
        pair_id: &str,
        message: &str,
        needs_user: bool,
    ) -> StoreResult<()> {
        if needs_user {
            self.set_status(
                pair_id,
                PairStatus::NeedsAttention,
                message,
                ActivityKind::Paused,
            )
        } else {
            self.db.insert_activity(&[(
                pair_id.into(),
                (self.clock)(),
                ActivityKind::Failed,
                None,
                Some(message.into()),
            )])
        }
    }

    fn set_status(
        &self,
        pair_id: &str,
        status: PairStatus,
        detail: &str,
        kind: ActivityKind,
    ) -> StoreResult<()> {
        let Some(current) = self.db.pair(pair_id)? else {
            return Ok(());
        };
        if current.status == status && current.status_detail.as_deref() == Some(detail) {
            return Ok(());
        }
        self.db.set_status(pair_id, status, Some(detail))?;
        self.db.insert_activity(&[(
            pair_id.into(),
            (self.clock)(),
            kind,
            None,
            Some(detail.into()),
        )])
    }
}

pub fn describe_conflict(c: &Conflict) -> String {
    match c.resolution {
        ConflictResolution::KeptBoth => match &c.conflict_copy {
            Some(copy) => format!("Both versions kept; the other one is {copy}"),
            None => "Both versions kept".into(),
        },
        ConflictResolution::LocalWon => "This computer's version was kept".into(),
        ConflictResolution::RemoteWon => "The Drive version was kept".into(),
        ConflictResolution::KeptModified => "The changed file was kept and copied back".into(),
        ConflictResolution::Pending => "Waiting for your choice".into(),
    }
}

fn conflict_rows(pair_id: &str, plan: &SyncPlan, now: i64) -> Vec<ActivityRow> {
    plan.conflicts
        .iter()
        .map(|c| {
            (
                pair_id.into(),
                now,
                ActivityKind::Conflict,
                Some(c.path.to_string()),
                Some(describe_conflict(c)),
            )
        })
        .collect()
}

fn to_activity(pair_id: &str, now: i64, result: &ActionResult) -> Option<ActivityRow> {
    let path = Some(result.action.path().to_string());
    match &result.outcome {
        ActionOutcome::Failed(m) => Some((
            pair_id.into(),
            now,
            ActivityKind::Failed,
            path,
            Some(m.clone()),
        )),
        ActionOutcome::Done => {
            done_kind(&result.action).map(|(k, d)| (pair_id.into(), now, k, path, d))
        }
        // Re-planned and blocked actions are retried by the next run; logging them would only add noise.
        ActionOutcome::Replan(_) | ActionOutcome::Skipped(_) => None,
    }
}

fn moved(reason: MoveReason, from: &str) -> Option<(ActivityKind, Option<String>)> {
    match reason {
        MoveReason::DetectedMove => Some((ActivityKind::Moved, Some(format!("from {from}")))),
        MoveReason::ConflictCopy | MoveReason::DuplicateRename => None, // reported as a conflict
    }
}

fn done_kind(action: &SyncAction) -> Option<(ActivityKind, Option<String>)> {
    match action {
        SyncAction::Upload { .. } => Some((ActivityKind::Uploaded, None)),
        SyncAction::Download { .. } => Some((ActivityKind::Downloaded, None)),
        SyncAction::MoveRemote { from, reason, .. }
        | SyncAction::MoveLocal { from, reason, .. } => moved(*reason, from.as_str()),
        SyncAction::CreateLocalFolder { .. } | SyncAction::CreateRemoteFolder { .. } => {
            Some((ActivityKind::FolderCreated, None))
        }
        SyncAction::TrashRemote { .. } => Some((ActivityKind::TrashedOnDrive, None)),
        SyncAction::RecycleLocal { .. } => Some((ActivityKind::RecycledLocally, None)),
        SyncAction::Link { .. } | SyncAction::ForgetBase { .. } => None,
    }
}
