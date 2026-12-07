//! The database, the base store under the engine, the recorder, settings and app folders.
use std::sync::Arc;

use drivesync_core::engine::no_progress;
use drivesync_core::plan::{ConflictStamp, StampTime};
use drivesync_core::testing::{FakeLocalStore, FakeRemoteStore};
use drivesync_core::*;
use drivesync_db::*;

fn pair(id: &str) -> SyncPair {
    SyncPair {
        id: id.into(),
        name: "Notes".into(),
        local_path: "/home/u/Notes".into(),
        local_volume: Some(42),
        drive_folder_id: "drive-1".into(),
        settings: PairSettings::default(),
        enabled: true,
        has_base: false,
        status: PairStatus::Idle,
        status_detail: None,
        last_sync_at: None,
        created_at: 1,
        vault_id: None,
    }
}

fn stamp() -> ConflictStamp {
    ConflictStamp {
        time: StampTime {
            year: 2026,
            month: 11,
            day: 12,
            hour: 14,
            minute: 30,
        },
        device_name: "Desk".into(),
    }
}

#[test]
fn pairs_round_trip_with_settings() {
    let db = Db::open_in_memory().unwrap();
    let mut p = pair("p1");
    p.settings = PairSettings {
        direction: SyncDirection::UploadOnly,
        conflict_policy: ConflictPolicy::Ask,
        mirror_deletions: true,
        mass_delete_guard: MassDeleteGuard {
            min_files: 5,
            min_fraction: 0.5,
        },
    };
    db.insert_pair(&p).unwrap();
    assert_eq!(db.pair("p1").unwrap(), Some(p.clone()));
    assert_eq!(db.pairs().unwrap(), vec![p]);
    db.set_enabled("p1", false).unwrap();
    assert!(!db.pair("p1").unwrap().unwrap().enabled);
}

#[test]
fn no_base_until_the_first_commit_then_an_empty_base() {
    let db = Db::open_in_memory().unwrap();
    db.insert_pair(&pair("p1")).unwrap();
    let base = SqliteBaseStore::new(db.clone(), "p1");
    assert_eq!(
        base.load().unwrap(),
        None,
        "rule 7: no base means merge only"
    );
    base.commit(&[]).unwrap();
    assert_eq!(
        base.load().unwrap(),
        Some(BaseSnapshot { entries: vec![] }),
        "an empty base is not 'no base'"
    );
}

#[test]
fn the_engine_runs_on_the_sqlite_base_and_converges() {
    let db = Db::open_in_memory().unwrap();
    db.insert_pair(&pair("p1")).unwrap();
    let local = Arc::new(FakeLocalStore::default());
    let remote = Arc::new(FakeRemoteStore::default());
    local.write("a.txt", "A");
    local.write("d/b.txt", "B");
    remote.write("c.txt", "C");
    let engine = SyncEngine::new(
        local.clone(),
        remote.clone(),
        Arc::new(SqliteBaseStore::new(db.clone(), "p1")),
    );
    let run = || {
        engine
            .sync(
                PairSettings::default(),
                stamp(),
                RunOptions::default(),
                &no_progress,
            )
            .unwrap()
    };
    assert!(matches!(run(), SyncOutcome::Completed { .. }));
    let paths: Vec<String> = db
        .base_paths("p1")
        .unwrap()
        .into_iter()
        .map(|(p, _)| p)
        .collect();
    assert_eq!(paths, vec!["a.txt", "c.txt", "d", "d/b.txt"]);
    match run() {
        SyncOutcome::Completed { plan, .. } => {
            assert!(plan.actions.is_empty(), "{:?}", plan.summary())
        }
        other => panic!("{other:?}"),
    }
    // Relinking drops the base, so the next run only merges.
    db.relink("p1", None, Some("drive-2")).unwrap();
    assert_eq!(db.load_base("p1").unwrap(), None);
    assert_eq!(db.pair("p1").unwrap().unwrap().drive_folder_id, "drive-2");
}

#[test]
fn a_version_1_database_gains_the_vault_column_and_keeps_its_pairs() {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("drivesync.db");
    Db::open(&path).unwrap().insert_pair(&pair("p1")).unwrap();
    // Back to how version 1 looked.
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch("ALTER TABLE pairs DROP COLUMN vault_id; PRAGMA user_version = 1;")
            .unwrap();
    }
    let db = Db::open(&path).unwrap();
    assert_eq!(db.schema_version(), 2);
    let p = db.pair("p1").unwrap().unwrap();
    assert_eq!((p.name.as_str(), p.vault_id), ("Notes", None));
}

#[test]
fn a_private_pair_keeps_its_vault_id() {
    let db = Db::open_in_memory().unwrap();
    let private = SyncPair {
        vault_id: Some("33fbbf981442da345af15099450e370b".into()),
        ..pair("p1")
    };
    db.insert_pair(&private).unwrap();
    db.insert_pair(&pair("p2")).unwrap();
    assert_eq!(db.pair("p1").unwrap().unwrap().vault_id, private.vault_id);
    assert_eq!(db.pair("p2").unwrap().unwrap().vault_id, None);
}

#[test]
fn removing_a_pair_cascades_to_its_rows() {
    let db = Db::open_in_memory().unwrap();
    db.insert_pair(&pair("p1")).unwrap();
    db.commit_base(
        "p1",
        &[BaseUpdate::Put(BaseEntry::folder(RelPath::of("d"), None))],
    )
    .unwrap();
    db.insert_activity(&[(
        "p1".into(),
        5,
        ActivityKind::Uploaded,
        Some("a".into()),
        None,
    )])
    .unwrap();
    db.set_resolution("p1", "a", ConflictPolicy::LocalWins)
        .unwrap();
    db.delete_pair("p1").unwrap();
    assert!(db.base_paths("p1").unwrap().is_empty());
    assert!(db.activity(None, 10).unwrap().is_empty());
    assert!(db.resolutions("p1").unwrap().is_empty());
}

#[test]
fn base_files_carry_drive_ids_and_recent_transfers_skip_other_kinds() {
    let db = Db::open_in_memory().unwrap();
    db.insert_pair(&pair("p1")).unwrap();
    let mut file = BaseEntry::folder(RelPath::of("d/a.txt"), Some("drive-a".into()));
    file.is_folder = false;
    db.commit_base(
        "p1",
        &[
            BaseUpdate::Put(BaseEntry::folder(RelPath::of("d"), Some("drive-d".into()))),
            BaseUpdate::Put(file),
        ],
    )
    .unwrap();
    assert_eq!(
        db.base_files("p1").unwrap(),
        vec![
            BaseFile {
                path: "d".into(),
                is_folder: true,
                remote_file_id: Some("drive-d".into()),
            },
            BaseFile {
                path: "d/a.txt".into(),
                is_folder: false,
                remote_file_id: Some("drive-a".into()),
            },
        ]
    );

    let row = |time: i64, kind: ActivityKind, path: Option<&str>| {
        ("p1".to_string(), time, kind, path.map(String::from), None)
    };
    db.insert_activity(&[
        row(1, ActivityKind::Uploaded, Some("old.txt")),
        row(2, ActivityKind::Failed, Some("broken.txt")),
        row(3, ActivityKind::Downloaded, Some("new.txt")),
        row(4, ActivityKind::Paused, None),
        row(5, ActivityKind::Conflict, Some("both.txt")),
    ])
    .unwrap();
    let recent: Vec<String> = db
        .recent_transfers(10)
        .unwrap()
        .into_iter()
        .filter_map(|a| a.path)
        .collect();
    assert_eq!(
        recent,
        ["new.txt", "old.txt"],
        "newest first, transfers only"
    );
    assert_eq!(db.recent_transfers(1).unwrap().len(), 1);
}

#[test]
fn the_recorder_logs_status_changes_once() {
    let db = Db::open_in_memory().unwrap();
    db.insert_pair(&pair("p1")).unwrap();
    let recorder = SyncRecorder::with_clock(db.clone(), Box::new(|| 1_000));
    let paused = SyncOutcome::Paused(plan::PauseReason::LocalSuddenlyEmpty);
    recorder.record("p1", &paused).unwrap();
    recorder.record("p1", &paused).unwrap();
    let p = db.pair("p1").unwrap().unwrap();
    assert_eq!(p.status, PairStatus::NeedsAttention);
    assert_eq!(
        db.activity(Some("p1"), 10).unwrap().len(),
        1,
        "logged once, not per run"
    );

    recorder
        .record(
            "p1",
            &SyncOutcome::NeedsDeleteConfirmation {
                delete_count: 25,
                pair_file_count: 30,
            },
        )
        .unwrap();
    let p = db.pair("p1").unwrap().unwrap();
    assert_eq!(p.status, PairStatus::WaitingForConfirmation);
    assert_eq!(
        p.status_detail.as_deref(),
        Some("25 of 30 files would be deleted")
    );

    recorder.record_failure("p1", "offline", false).unwrap();
    assert_eq!(
        db.pair("p1").unwrap().unwrap().status,
        PairStatus::WaitingForConfirmation,
        "transient failures keep the status"
    );
}

#[test]
fn the_recorder_stores_a_completed_run() {
    let db = Db::open_in_memory().unwrap();
    db.insert_pair(&pair("p1")).unwrap();
    let local = Arc::new(FakeLocalStore::default());
    let remote = Arc::new(FakeRemoteStore::default());
    local.write("a.txt", "mine");
    remote.write("a.txt", "theirs");
    remote.google_doc("Doc");
    let engine = SyncEngine::new(
        local,
        remote,
        Arc::new(SqliteBaseStore::new(db.clone(), "p1")),
    );
    let outcome = engine
        .sync(
            PairSettings::default(),
            stamp(),
            RunOptions::default(),
            &no_progress,
        )
        .unwrap();
    let recorder = SyncRecorder::with_clock(db.clone(), Box::new(|| 7_000));
    recorder.record("p1", &outcome).unwrap();
    let conflicts = db.conflicts(None).unwrap();
    assert_eq!(conflicts.len(), 1);
    assert_eq!(
        conflicts[0].conflict_copy.as_deref(),
        Some("a (conflict 2026-11-12 14-30 Desk).txt")
    );
    assert_eq!(db.skipped("p1").unwrap().len(), 1);
    let kinds: Vec<ActivityKind> = db
        .activity(Some("p1"), 10)
        .unwrap()
        .into_iter()
        .map(|a| a.kind)
        .collect();
    assert!(kinds.contains(&ActivityKind::Uploaded));
    assert!(kinds.contains(&ActivityKind::Downloaded));
    assert!(kinds.contains(&ActivityKind::Conflict));
    let p = db.pair("p1").unwrap().unwrap();
    assert_eq!((p.status, p.last_sync_at), (PairStatus::Idle, Some(7_000)));
    assert_eq!(db.prune_activity(8_000).unwrap(), kinds.len());
}

#[test]
fn a_database_from_a_newer_app_is_refused_and_reopening_keeps_data() {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("x/drivesync.db");
    {
        let db = Db::open(&path).unwrap();
        db.insert_pair(&pair("p1")).unwrap();
        assert_eq!(db.schema_version(), 2);
    }
    assert_eq!(Db::open(&path).unwrap().pairs().unwrap().len(), 1);
    rusqlite::Connection::open(&path)
        .unwrap()
        .pragma_update(None, "user_version", 99)
        .unwrap();
    assert!(Db::open(&path).is_err());
}

#[test]
fn settings_round_trip_and_are_clamped() {
    let dir = tempfile::TempDir::new().unwrap();
    let path = dir.path().join("settings.toml");
    assert_eq!(Settings::load(&path), Settings::default());
    let s = Settings {
        sync_interval_minutes: 1,
        device_name: Some("Desk".into()),
        ..Settings::default()
    };
    s.save(&path).unwrap();
    let loaded = Settings::load(&path);
    assert_eq!(loaded.sync_interval_minutes, 5, "clamped to the minimum");
    assert_eq!(loaded.effective_device_name(), "Desk");
    std::fs::write(&path, "sync_interval_minutes = 30\n").unwrap();
    let older = Settings::load(&path);
    assert!(
        older.pause_on_low_battery && !older.close_notice_shown,
        "keys missing from an older file take their defaults"
    );
    std::fs::write(&path, "garbage = [").unwrap();
    assert_eq!(
        Settings::load(&path),
        Settings::default(),
        "a broken file falls back to defaults"
    );
}

#[test]
fn app_dirs_can_be_redirected() {
    let dir = tempfile::TempDir::new().unwrap();
    let dirs = AppDirs::under(dir.path());
    dirs.create_all().unwrap();
    assert!(dirs.database().starts_with(dir.path()));
    assert!(dirs.logs.is_dir());
}
