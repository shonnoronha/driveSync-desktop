//! The three-way planner: a pure function from (local now, remote now, base) to a plan.
//!
//! Safety rules enforced here:
//! 1. An unreachable or suddenly empty side pauses the pair; it never produces deletes.
//! 3. Each side is compared only with its own base values; timestamps cross sides only for NEWEST_WINS.
//! 6. Temp/ignored files are invisible to the planner.
//! 7. Without a base the planner only merges (link / copy / keep-both) and never deletes.
//! 8. One-way pairs propagate deletes only with "mirror deletions".
//! 9. The mass-delete guard asks before deleting > 20 files and > 10% of the pair.
//! 10. Deletes are always trash / recycle actions.
//!
//! Rules 2, 4, 5 and 6 (verify + rename) are executor duties; actions carry the expected state for rule 4.

pub mod builder;
pub mod rules;
pub mod types;

pub use builder::{Change, local_change, remote_change};
pub use rules::*;
pub use types::*;

use crate::model::{LocalEntry, RelPath, RemoteEntry, Snapshot};
use builder::PlanBuilder;

pub fn plan(input: &PlanInput) -> Result<PlanResult, PlanInvariantViolation> {
    match (&input.local, &input.remote) {
        (Snapshot::Unavailable(reason), _) => Ok(PlanResult::Paused(
            PauseReason::LocalUnreachable(reason.clone()),
        )),
        (_, Snapshot::Unavailable(reason)) => Ok(PlanResult::Paused(
            PauseReason::RemoteUnreachable(reason.clone()),
        )),
        (Snapshot::Available(local), Snapshot::Available(remote)) => {
            plan_available(input, local, remote)
        }
    }
}

fn plan_available(
    input: &PlanInput,
    local_entries: &[LocalEntry],
    remote_entries: &[RemoteEntry],
) -> Result<PlanResult, PlanInvariantViolation> {
    let (local_ignored, local): (Vec<LocalEntry>, Vec<LocalEntry>) = local_entries
        .iter()
        .cloned()
        .partition(|e| is_ignored(&e.path));
    let (remote_ignored, remote_all): (Vec<RemoteEntry>, Vec<RemoteEntry>) = remote_entries
        .iter()
        .cloned()
        .partition(|e| is_ignored(&e.path));
    let (google_native, remote): (Vec<RemoteEntry>, Vec<RemoteEntry>) =
        remote_all.into_iter().partition(|e| e.is_google_native());
    if let Some(reason) = suddenly_empty(input, &local, &remote) {
        return Ok(PlanResult::Paused(reason));
    }

    let pre_skipped = google_native
        .iter()
        .map(|e| Skipped {
            path: e.path.clone(),
            reason: SkipReason::GoogleNative,
        })
        .collect();
    let local_untracked: Vec<RelPath> = local_ignored.iter().map(|e| e.path.clone()).collect();
    let remote_untracked: Vec<RelPath> = remote_ignored
        .iter()
        .chain(google_native.iter())
        .map(|e| e.path.clone())
        .collect();
    let plan = PlanBuilder::new(
        local,
        remote,
        input,
        pre_skipped,
        local_untracked,
        remote_untracked,
    )
    .build();

    // Rule 7, belt and braces: a run without a base never deletes anything.
    if input.base.is_none() && plan.actions.iter().any(|a| a.is_delete()) {
        return Err(PlanInvariantViolation(
            "Planner produced deletes without a base snapshot".into(),
        ));
    }

    let pair_file_count = input
        .base
        .as_ref()
        .map(|b| b.entries.iter().filter(|e| !e.is_folder).count())
        .unwrap_or(0);
    let guard = input.settings.mass_delete_guard;
    let deletes = plan.delete_count();
    let trips_guard =
        deletes > guard.min_files && (deletes as f64) > guard.min_fraction * pair_file_count as f64;
    if trips_guard && !input.deletions_confirmed {
        Ok(PlanResult::NeedsDeleteConfirmation {
            plan,
            delete_count: deletes,
            pair_file_count,
        })
    } else {
        Ok(PlanResult::Ready(plan))
    }
}

fn suddenly_empty(
    input: &PlanInput,
    local: &[LocalEntry],
    remote: &[RemoteEntry],
) -> Option<PauseReason> {
    let base_has_files = input
        .base
        .as_ref()
        .is_some_and(|b| b.entries.iter().any(|e| !e.is_folder));
    if !base_has_files {
        None
    } else if local.iter().all(|e| e.is_folder) {
        Some(PauseReason::LocalSuddenlyEmpty)
    } else if remote.iter().all(|e| e.is_folder) {
        Some(PauseReason::RemoteSuddenlyEmpty)
    } else {
        None
    }
}
