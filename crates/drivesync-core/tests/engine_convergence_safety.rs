//! Echo suppression / convergence, no-base merges, multi-device, checkpointing, delete safety and progress.
//! Port of `ConvergenceScenarioTest`, `DeleteSafetyScenarioTest` and `ProgressTest`.
mod harness;
use std::sync::{Arc, Mutex};

use harness::*;

#[test]
fn first_sync_merges_both_sides_without_deleting_anything() {
    let p = Phone::new();
    p.local.write("only-local.txt", "L");
    p.local.write("same.txt", "same");
    p.local.write("diff.txt", "local version");
    p.local.write("Photos/2026/a.jpg", "jpg-a");
    p.remote.write("only-drive.txt", "D");
    let same_id = p.remote.write("same.txt", "same");
    p.remote.write("diff.txt", "drive version");
    p.remote.write("Docs/b.pdf", "pdf-b");
    let (plan, _) = p.run_clean();
    assert_eq!(
        p.transfers_of("same.txt"),
        vec![],
        "same content links without transfer"
    );
    assert_eq!(p.remote.file_id("same.txt"), same_id);
    let copy = copy_of("diff.txt");
    assert_eq!(
        p.local.files(),
        map(&[
            ("only-local.txt", "L"),
            ("same.txt", "same"),
            ("diff.txt", "local version"),
            (&copy, "drive version"),
            ("Photos/2026/a.jpg", "jpg-a"),
            ("only-drive.txt", "D"),
            ("Docs/b.pdf", "pdf-b"),
        ])
    );
    assert_eq!(plan.conflicts.len(), 1);
    assert_eq!(plan.conflicts[0].kind, ConflictKind::BothNew);
    assert_eq!(plan.conflicts[0].resolution, ConflictResolution::KeptBoth);
    p.assert_mirrored();
    assert_eq!(p.remote.trashed(), Vec::<String>::new());
    assert!(p.local.recycled().is_empty());
    p.assert_converged();
}

#[test]
fn reinstall_with_both_sides_populated_links_everything_without_transfers_or_deletes() {
    let p = Phone::new();
    p.local.write("a.txt", "A");
    p.local.write("Music/song.mp3", "la la");
    p.remote.write("b.txt", "B");
    p.run_clean();
    let before = p.local.files();
    p.base.clear();
    let (plan, _) = p.run_clean();
    assert!(
        plan.actions
            .iter()
            .all(|a| matches!(a, SyncAction::Link { .. })),
        "{:?}",
        plan.actions
    );
    assert_eq!(p.writes(), Vec::<String>::new());
    assert_eq!(p.local.files(), before);
    p.assert_mirrored();
    p.assert_converged();
}

#[test]
fn reinstall_restores_files_missing_on_one_side_instead_of_deleting_them() {
    let p = Phone::new();
    for (k, v) in [("a.txt", "A"), ("b.txt", "B"), ("c.txt", "C")] {
        p.local.write(k, v);
    }
    p.run_clean();
    p.base.clear();
    p.local.delete("a.txt");
    p.remote.trash_at("b.txt");
    p.run_clean();
    assert_eq!(
        p.local.files(),
        map(&[("a.txt", "A"), ("b.txt", "B"), ("c.txt", "C")])
    );
    assert!(p.local.recycled().is_empty());
    assert_eq!(
        p.remote.trashed(),
        vec!["b.txt"],
        "only the user's own trash"
    );
    p.assert_mirrored();
    p.assert_converged();
}

#[test]
fn every_kind_of_change_converges_and_the_next_run_is_empty() {
    let p = Phone::new();
    for n in [
        "edit-local",
        "edit-drive",
        "del-local",
        "del-drive",
        "touch",
        "keep",
    ] {
        p.local.write(&format!("f/{n}.txt"), &format!("v1 {n}"));
    }
    p.run_clean();
    p.assert_converged();
    p.local.write("f/edit-local.txt", "v2 local");
    p.remote.write("f/edit-drive.txt", "v2 drive");
    p.local.delete("f/del-local.txt");
    p.remote.trash_at("f/del-drive.txt");
    p.local.touch("f/touch.txt");
    p.local.write("new/local.txt", "new local");
    p.remote.write("new2/drive.txt", "new drive");
    p.run_clean();
    assert_eq!(
        p.local.files(),
        map(&[
            ("f/edit-local.txt", "v2 local"),
            ("f/edit-drive.txt", "v2 drive"),
            ("f/touch.txt", "v1 touch"),
            ("f/keep.txt", "v1 keep"),
            ("new/local.txt", "new local"),
            ("new2/drive.txt", "new drive"),
        ])
    );
    p.assert_mirrored();
    p.assert_converged();
}

#[test]
fn two_devices_sharing_one_drive_folder_converge() {
    let drive = Arc::new(FakeRemoteStore::default());
    let a = Phone::with(drive.clone(), 1_000_000);
    let b = Phone::with(drive.clone(), 5_000_000);
    a.local.write("notes/todo.md", "1");
    a.local.write("shared.txt", "0");
    a.run_clean();
    b.run_clean();
    assert_eq!(a.local.files(), b.local.files());
    // A → Drive → B
    a.local.write("notes/todo.md", "2");
    a.run_clean();
    b.run_clean();
    assert_eq!(b.local.content("notes/todo.md").as_deref(), Some("2"));
    // B deletes → Drive trash → A's recycle folder
    b.local.delete("notes/todo.md");
    b.run_clean();
    a.run_clean();
    assert!(!a.local.exists("notes/todo.md"));
    assert_eq!(
        a.local.recycled().get("notes/todo.md").map(String::as_str),
        Some("2")
    );
    assert!(drive.trashed().contains(&"notes/todo.md".to_string()));
    // Simultaneous edits become keep-both on every device.
    a.local.write("shared.txt", "from A");
    b.local.write("shared.txt", "from B");
    a.run_clean();
    b.run_clean();
    a.run_clean();
    let expected = map_owned(vec![
        ("shared.txt".into(), "from B"),
        (copy_of("shared.txt"), "from A"),
    ]);
    assert_eq!(a.local.files(), expected);
    assert_eq!(b.local.files(), expected);
    a.assert_mirrored();
    b.assert_mirrored();
    a.assert_converged();
    b.assert_converged();
}

#[test]
fn base_is_checkpointed_after_every_completed_action_not_only_at_the_end() {
    let p = Phone::new();
    for (k, v) in [("a.txt", "A"), ("b.txt", "B"), ("c.txt", "C")] {
        p.local.write(k, v);
    }
    let commits_at_upload = Arc::new(Mutex::new(Vec::new()));
    let (seen, base) = (commits_at_upload.clone(), p.base.clone());
    p.on_remote(Box::new(move |op, _| {
        if op == RemoteOp::Upload {
            seen.lock().unwrap().push(base.commits());
        }
        Ok(())
    }));
    p.run_clean();
    assert_eq!(*commits_at_upload.lock().unwrap(), vec![0, 1, 2]);
    assert_eq!(
        p.base.commits(),
        4,
        "three actions plus the end-of-run marker"
    );
    assert_eq!(p.base.paths(), set(&["a.txt", "b.txt", "c.txt"]));
}

// ---- Trash and recycle ----

#[test]
fn local_delete_moves_the_drive_file_to_trash() {
    let p = synced_phone(&[("a.txt", "A"), ("b.txt", "B")], false);
    p.local.delete("a.txt");
    p.run_clean();
    assert_eq!(p.remote.trashed(), vec!["a.txt"]);
    p.assert_mirrored();
    p.assert_converged();
}

#[test]
fn drive_delete_moves_the_local_file_to_the_recycle_folder() {
    let p = synced_phone(&[("a.txt", "A"), ("b.txt", "B")], false);
    p.remote.trash_at("a.txt");
    p.run_clean();
    assert_eq!(p.local.recycled(), map(&[("a.txt", "A")]));
    p.assert_mirrored();
    p.assert_converged();
}

#[test]
fn local_folder_delete_trashes_its_files_and_the_folder_on_drive() {
    let p = synced_phone(
        &[
            ("Trip/a.jpg", "a"),
            ("Trip/day2/b.jpg", "b"),
            ("keep.txt", "k"),
        ],
        false,
    );
    p.local.delete("Trip");
    p.run_clean();
    let trashed: std::collections::HashSet<String> = p.remote.trashed().into_iter().collect();
    assert_eq!(
        trashed,
        set(&["Trip/a.jpg", "Trip/day2/b.jpg", "Trip/day2", "Trip"])
    );
    p.assert_mirrored();
    p.assert_converged();
}

#[test]
fn remote_wins_keeps_the_overwritten_unsynced_local_edit_in_the_recycle_folder() {
    let s = PairSettings {
        conflict_policy: ConflictPolicy::RemoteWins,
        ..PairSettings::default()
    };
    let p = synced_phone(&[("a.txt", "v1")], false);
    p.local.write("a.txt", "mine");
    p.remote.write("a.txt", "theirs");
    p.run_clean_s(s);
    assert_eq!(p.local.content("a.txt").as_deref(), Some("theirs"));
    assert_eq!(p.local.recycled(), map(&[("a.txt", "mine")]));
    p.assert_mirrored();
    p.assert_converged_s(s);
}

#[test]
fn a_plain_download_over_an_unchanged_synced_file_does_not_fill_the_recycle_folder() {
    let p = synced_phone(&[("a.txt", "v1")], false);
    p.remote.write("a.txt", "v2");
    p.run_clean();
    assert_eq!(p.local.content("a.txt").as_deref(), Some("v2"));
    assert!(p.local.recycled().is_empty());
    p.assert_converged();
}

// ---- Unavailable or suddenly empty ----

fn assert_paused_without_writes(p: &Phone, reason: PauseReason) {
    let commits = p.base.commits();
    let local_before = p.local.files();
    let remote_before = p.remote.files();
    assert_eq!(p.sync(), SyncOutcome::Paused(reason));
    assert_eq!(p.writes(), Vec::<String>::new());
    assert_eq!(p.base.commits(), commits);
    assert_eq!(p.local.files(), local_before);
    assert_eq!(p.remote.files(), remote_before);
    assert!(p.local.recycled().is_empty());
}

#[test]
fn unreachable_local_folder_pauses_without_writing_anything() {
    let p = synced_phone(&[("a.txt", "A")], false);
    p.local.set_unavailable(Some("SD card removed"));
    p.remote.write("a.txt", "drive edit");
    assert_paused_without_writes(&p, PauseReason::LocalUnreachable("SD card removed".into()));
    assert_eq!(p.remote.trashed(), Vec::<String>::new());
    p.local.set_unavailable(None);
    p.run_clean();
    assert_eq!(p.local.content("a.txt").as_deref(), Some("drive edit"));
    p.assert_converged();
}

#[test]
fn unreachable_drive_folder_pauses_without_writing_anything() {
    let p = synced_phone(&[("a.txt", "A"), ("b.txt", "B")], false);
    p.remote.set_unavailable(Some("pair folder trashed"));
    assert_paused_without_writes(
        &p,
        PauseReason::RemoteUnreachable("pair folder trashed".into()),
    );
    p.remote.set_unavailable(None);
    p.assert_converged();
}

#[test]
fn suddenly_empty_sides_pause_instead_of_deleting() {
    let p = synced_phone(&[("a.txt", "A"), ("dir/b.txt", "B")], false);
    p.local.delete("a.txt");
    p.local.delete("dir/b.txt");
    assert_paused_without_writes(&p, PauseReason::LocalSuddenlyEmpty);
    assert_eq!(p.remote.trashed(), Vec::<String>::new());

    let p = synced_phone(&[("a.txt", "A"), ("b.txt", "B")], false);
    p.remote.trash_at("a.txt");
    p.remote.trash_at("b.txt");
    assert_paused_without_writes(&p, PauseReason::RemoteSuddenlyEmpty);
    assert_eq!(p.local.files(), map(&[("a.txt", "A"), ("b.txt", "B")]));

    let p = synced_phone(&[("a.txt", "A")], false);
    p.remote.google_doc("Notes");
    p.remote.trash_at("a.txt");
    assert_paused_without_writes(&p, PauseReason::RemoteSuddenlyEmpty);
}

#[test]
fn mass_delete_asks_first_and_runs_only_after_confirmation() {
    let names: Vec<String> = (0..30).map(|i| format!("f{i:02}.txt")).collect();
    let contents: Vec<String> = names.iter().map(|n| format!("content {n}")).collect();
    let files: Vec<(&str, &str)> = names
        .iter()
        .zip(&contents)
        .map(|(n, c)| (n.as_str(), c.as_str()))
        .collect();
    let p = synced_phone(&files, false);
    for n in names.iter().take(25) {
        p.local.delete(n);
    }
    let commits = p.base.commits();
    assert_eq!(
        p.sync(),
        SyncOutcome::NeedsDeleteConfirmation {
            delete_count: 25,
            pair_file_count: 30
        }
    );
    assert_eq!(p.writes(), Vec::<String>::new());
    assert_eq!(p.base.commits(), commits);
    assert_eq!(p.remote.files().len(), 30);
    match p.sync_with(PairSettings::default(), true).unwrap() {
        SyncOutcome::Completed { report, .. } => assert!(report.all_done()),
        other => panic!("{other:?}"),
    }
    let trashed: std::collections::HashSet<String> = p.remote.trashed().into_iter().collect();
    assert_eq!(trashed, names.iter().take(25).cloned().collect());
    p.assert_mirrored();
    p.assert_converged();
}

#[test]
fn google_docs_are_never_downloaded_trashed_or_tracked() {
    let p = Phone::new();
    p.local.write("a.txt", "A");
    p.remote.google_doc("Meeting notes");
    let (plan, _) = p.run_clean();
    assert!(plan.skipped.contains(&Skipped {
        path: RelPath::of("Meeting notes"),
        reason: SkipReason::GoogleNative
    }));
    assert_eq!(p.transfers_of("Meeting notes"), vec![]);
    assert!(!p.local.exists("Meeting notes"));
    assert!(!p.base.paths().contains("Meeting notes"));
    p.assert_converged();
    assert_eq!(p.remote.trashed(), Vec::<String>::new());
}

#[test]
fn local_folder_delete_keeps_a_drive_folder_that_holds_a_google_doc() {
    let p = synced_phone(&[("Shared/a.txt", "A"), ("keep.txt", "k")], false);
    p.remote.google_doc("Shared/Plan");
    p.local.delete("Shared");
    let (plan, _) = p.run_clean();
    assert_eq!(p.remote.trashed(), vec!["Shared/a.txt"]);
    assert!(p.remote.folders().contains("Shared"));
    assert!(
        !plan.actions.iter().any(
            |a| matches!(a, SyncAction::TrashRemote { path, .. } if path.as_str() == "Shared")
        )
    );
    p.assert_mirrored();
    p.assert_converged();
}

// ---- Progress ----

#[test]
fn reports_checking_then_each_file_operation() {
    let local = Arc::new(FakeLocalStore::default());
    local.write("a.md", "a");
    local.write("d/b.md", "b");
    let updates = Mutex::new(Vec::new());
    let engine = SyncEngine::new(
        local,
        Arc::new(FakeRemoteStore::default()),
        Arc::new(InMemoryBaseStore::default()),
    );
    engine
        .sync(
            PairSettings::default(),
            test_stamp(),
            RunOptions::default(),
            &|p| updates.lock().unwrap().push(p),
        )
        .unwrap();
    let t = |done, total| SyncProgress::Transferring { done, total };
    assert_eq!(
        *updates.lock().unwrap(),
        vec![SyncProgress::Checking, t(0, 3), t(1, 3), t(2, 3), t(3, 3)]
    );
}

#[test]
fn bookkeeping_is_not_counted_and_a_paused_run_only_checks() {
    let local = Arc::new(FakeLocalStore::default());
    local.write("a.md", "same");
    let remote = Arc::new(FakeRemoteStore::default());
    remote.write("a.md", "same");
    let updates = Mutex::new(Vec::new());
    SyncEngine::new(
        local.clone(),
        remote.clone(),
        Arc::new(InMemoryBaseStore::default()),
    )
    .sync(
        PairSettings::default(),
        test_stamp(),
        RunOptions::default(),
        &|p| updates.lock().unwrap().push(p),
    )
    .unwrap();
    assert_eq!(
        *updates.lock().unwrap(),
        vec![
            SyncProgress::Checking,
            SyncProgress::Transferring { done: 0, total: 0 }
        ]
    );

    local.set_unavailable(Some("gone"));
    let paused = Mutex::new(Vec::new());
    SyncEngine::new(local, remote, Arc::new(InMemoryBaseStore::default()))
        .sync(
            PairSettings::default(),
            test_stamp(),
            RunOptions::default(),
            &|p| paused.lock().unwrap().push(p),
        )
        .unwrap();
    assert_eq!(*paused.lock().unwrap(), vec![SyncProgress::Checking]);
}
