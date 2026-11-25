//! Storage for Drive Sync: the SQLite database ([`db`]), the run recorder ([`recorder`]) and settings and app
//! folders ([`settings`]).

pub mod db;
pub mod recorder;
pub mod settings;

pub use db::{
    Activity, ActivityKind, BaseFile, Db, PairStatus, SqliteBaseStore, StoredConflict, StoredSkip,
    SyncPair, new_pair_id,
};
pub use recorder::{SyncRecorder, describe_conflict, describe_pause, now_ms};
pub use settings::{AppDirs, Settings, Theme, host_name};
