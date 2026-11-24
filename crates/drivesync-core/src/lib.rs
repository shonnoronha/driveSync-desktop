//! The Drive Sync engine, ported from the Android app's `core-sync` and kept identical to it.
//!
//! - [`model`]: paths, entries, snapshots and per-pair settings.
//! - [`plan`]: the pure three-way planner (decision matrix, safety rules, conflict names, ignore rules).
//! - [`engine`]: the executor and the per-pair pipeline.
//! - [`store`]: the traits the Drive client, the local file system and the database implement.
//!
//! This crate does no I/O of its own.

pub mod engine;
pub mod model;
pub mod plan;
pub mod store;

#[cfg(feature = "testing")]
pub mod testing;

pub use engine::{
    ActionOutcome, ActionResult, ExecutionReport, RunError, RunOptions, SyncEngine, SyncOutcome,
    SyncProgress,
};
pub use model::*;
pub use store::*;
