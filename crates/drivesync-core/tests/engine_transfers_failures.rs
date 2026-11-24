//! Re-check before write, changes during upload, temp → verify → rename, per-file error isolation, crash
//! idempotency, moves and one-way pairs. Port of `TransferSafetyScenarioTest`, `FailureRecoveryScenarioTest`
//! and `MovesAndDirectionScenarioTest`.
mod harness;
use harness::*;

// ---- Rule 4: re-check before write ----

#[test]
fn drive_edit_between_scan_and_upload_replans_and_the_next_run_keeps_both() {
    let mut p = synced_phone(&[("a.txt", "v1")], true);
    p.local.write("a.txt", "local edit");
    let remote = p.remote.clone();
    p.on_remote(once(RemoteOp::Stat, "a.txt", move || {
        remote.write("a.txt", "drive edit");
        Ok(())
    }));
    let (_, report) = p.run();
    assert!(is_replan(&outcome_of(&report, "Upload", "a.txt")));
    assert_eq!(p.remote.content("a.txt").as_deref(), Some("drive edit"));
    assert_eq!(p.local.content("a.txt").as_deref(), Some("local edit"));
    assert_eq!(
        p.base.entry("a.txt").and_then(|e| e.md5),
        Some(md5_hex(b"v1")),
        "base untouched"
    );
    p.restart();
    let (plan, _) = p.run_clean();
    assert_eq!(plan.conflicts.len(), 1);
    assert_eq!(plan.conflicts[0].kind, ConflictKind::BothModified);
    assert_eq!(plan.conflicts[0].resolution, ConflictResolution::KeptBoth);
    assert_eq!(p.local.content("a.txt").as_deref(), Some("local edit"));
    assert_eq!(
        p.local.content(&copy_of("a.txt")).as_deref(),
        Some("drive edit")
    );
    p.assert_mirrored();
    p.assert_converged();
}

#[test]
fn local_edit_between_scan_and_download_replans_and_the_next_run_keeps_both() {
    let mut p = synced_phone(&[("a.txt", "v1")], true);
    p.remote.write("a.txt", "drive edit");
    let local = p.local.clone();
    p.on_local(once(
        LocalOp::WriteTemp,
        ".a.txt.drivesync-part",
        move || {
            local.write("a.txt", "local edit");
            Ok(())
        },
    ));
    let (_, report) = p.run();
    assert!(is_replan(&outcome_of(&report, "Download", "a.txt")));
    assert_eq!(p.local.content("a.txt").as_deref(), Some("local edit"));
    p.assert_no_temp_files();
    p.restart();
    p.run_clean();
    assert_eq!(p.local.content("a.txt").as_deref(), Some("local edit"));
    assert_eq!(
        p.local.content(&copy_of("a.txt")).as_deref(),
        Some("drive edit")
    );
    p.assert_mirrored();
    p.assert_converged();
}

#[test]
fn drive_edit_before_a_trash_replans_and_the_edit_is_restored_locally() {
    let mut p = synced_phone(&[("a.txt", "v1")], true);
    p.local.delete("a.txt");
    let remote = p.remote.clone();
    p.on_remote(once(RemoteOp::Stat, "a.txt", move || {
        remote.write("a.txt", "drive edit");
        Ok(())
    }));
    let (_, report) = p.run();
    assert!(is_replan(&outcome_of(&report, "TrashRemote", "a.txt")));
    assert_eq!(p.remote.trashed(), Vec::<String>::new());
    p.restart();
    p.run_clean();
    assert_eq!(p.local.content("a.txt").as_deref(), Some("drive edit"));
    p.assert_mirrored();
    p.assert_converged();
}

#[test]
fn local_edit_before_a_recycle_replans_and_the_edit_is_uploaded_again() {
    let mut p = synced_phone(&[("a.txt", "v1")], true);
    p.remote.trash_at("a.txt");
    let local = p.local.clone();
    p.on_local(once(LocalOp::Stat, "a.txt", move || {
        local.write("a.txt", "local edit");
        Ok(())
    }));
    let (_, report) = p.run();
    assert!(is_replan(&outcome_of(&report, "RecycleLocal", "a.txt")));
    assert!(p.local.recycled().is_empty());
    p.restart();
    p.run_clean();
    assert_eq!(p.remote.content("a.txt").as_deref(), Some("local edit"));
    p.assert_mirrored();
    p.assert_converged();
}

// ---- Rule 5: changed during upload ----

#[test]
fn new_file_changed_while_uploading_is_abandoned_and_uploaded_next_run() {
    let mut p = synced_phone(&[], true);
    p.local.write("big.bin", "v1");
    let local = p.local.clone();
    p.on_local(once(LocalOp::Read, "big.bin", move || {
        local.write("big.bin", "v2 longer");
        Ok(())
    }));
    let (_, report) = p.run();
    assert!(is_replan(&outcome_of(&report, "Upload", "big.bin")));
    assert!(!p.remote.files().contains_key("big.bin"));
    assert!(p.base.entry("big.bin").is_none());
    p.restart();
    p.run_clean();
    assert_eq!(p.remote.content("big.bin").as_deref(), Some("v2 longer"));
    p.assert_mirrored();
    p.assert_converged();
}

#[test]
fn edited_file_changed_while_uploading_leaves_drive_and_base_at_the_old_version() {
    let mut p = synced_phone(&[("a.txt", "v1")], true);
    let id = p.remote.file_id("a.txt");
    p.local.write("a.txt", "v2");
    let local = p.local.clone();
    p.on_local(once(LocalOp::Read, "a.txt", move || {
        local.write("a.txt", "v3");
        Ok(())
    }));
    let (_, report) = p.run();
    assert!(is_replan(&outcome_of(&report, "Upload", "a.txt")));
    assert_eq!(p.remote.content("a.txt").as_deref(), Some("v1"));
    assert_eq!(
        p.base.entry("a.txt").and_then(|e| e.md5),
        Some(md5_hex(b"v1"))
    );
    p.restart();
    p.run_clean();
    assert_eq!(p.remote.content("a.txt").as_deref(), Some("v3"));
    assert_eq!(
        p.remote.file_id("a.txt"),
        id,
        "the Drive file is updated in place"
    );
    p.assert_mirrored();
    p.assert_converged();
}

// ---- Rule 6: downloads ----

#[test]
fn truncated_download_fails_removes_the_temp_file_and_leaves_the_target_untouched() {
    let p = synced_phone(&[("a.txt", "v1")], true);
    p.remote.write("a.txt", "drive edit");
    p.remote.write("new.txt", "brand new");
    p.remote
        .set_download_transform(Some(Box::new(|mut b: Vec<u8>| {
            b.truncate(b.len() - 2);
            b
        })));
    let (_, report) = p.run();
    assert!(is_failed(&outcome_of(&report, "Download", "a.txt")));
    assert!(is_failed(&outcome_of(&report, "Download", "new.txt")));
    assert_eq!(p.local.content("a.txt").as_deref(), Some("v1"));
    assert!(!p.local.exists("new.txt"));
    assert_eq!(
        p.base.entry("a.txt").and_then(|e| e.md5),
        Some(md5_hex(b"v1"))
    );
    p.assert_no_temp_files();
    p.remote.set_download_transform(None);
    p.run_clean();
    assert_eq!(p.local.content("a.txt").as_deref(), Some("drive edit"));
    p.assert_mirrored();
    p.assert_converged();
}

#[test]
fn same_size_corrupted_download_fails_the_md5_check() {
    let p = synced_phone(&[("a.txt", "v1")], true);
    p.remote.write("a.txt", "abcdef");
    p.remote
        .set_download_transform(Some(Box::new(|mut b: Vec<u8>| {
            b.reverse();
            b
        })));
    let (_, report) = p.run();
    assert_eq!(
        outcome_of(&report, "Download", "a.txt"),
        ActionOutcome::Failed("downloaded file failed MD5 check".into())
    );
    assert_eq!(p.local.content("a.txt").as_deref(), Some("v1"));
    p.assert_no_temp_files();
    p.remote.set_download_transform(None);
    p.run_clean();
    p.assert_mirrored();
    p.assert_converged();
}

#[test]
fn local_file_appearing_at_the_target_during_a_download_replans_into_keep_both() {
    let mut p = synced_phone(&[], true);
    p.remote.write("new.txt", "drive");
    let local = p.local.clone();
    p.on_local(once(
        LocalOp::WriteTemp,
        ".new.txt.drivesync-part",
        move || {
            local.write("new.txt", "local");
            Ok(())
        },
    ));
    let (_, report) = p.run();
    assert!(is_replan(&outcome_of(&report, "Download", "new.txt")));
    assert_eq!(p.local.content("new.txt").as_deref(), Some("local"));
    p.assert_no_temp_files();
    p.restart();
    p.run_clean();
    assert_eq!(p.local.content("new.txt").as_deref(), Some("local"));
    assert_eq!(
        p.local.content(&copy_of("new.txt")).as_deref(),
        Some("drive")
    );
    p.assert_mirrored();
    p.assert_converged();
}

#[test]
fn partial_temp_files_of_failed_downloads_are_cleaned_up() {
    let mut p = synced_phone(&[], true);
    p.remote.write("new.txt", "drive");
    p.on_remote(once(RemoteOp::Download, "new.txt", || {
        fail("connection reset")
    }));
    let (_, report) = p.run();
    assert!(is_failed(&outcome_of(&report, "Download", "new.txt")));
    assert!(!p.local.exists("new.txt"));
    p.restart();
    p.remote.trash_at("new.txt");
    p.run_clean();
    p.assert_no_temp_files();
    p.assert_converged();

    let mut p = synced_phone(&[], true);
    p.remote.write("new.txt", "drive");
    p.on_remote(once(RemoteOp::Download, "new.txt", || {
        fail("connection reset")
    }));
    p.run();
    p.restart();
    p.run_clean();
    assert_eq!(p.local.content("new.txt").as_deref(), Some("drive"));
    p.assert_mirrored();
    p.assert_converged();
}

#[test]
fn next_run_deletes_a_leftover_temp_file_whose_download_is_no_longer_needed() {
    let mut p = synced_phone(&[], true);
    p.remote.write("new.txt", "drive");
    p.on_local(once(LocalOp::CommitTemp, "new.txt", killed));
    p.crash();
    assert_eq!(
        p.local.temp_files(),
        set(&[".new.txt.drivesync-part"]),
        "precondition: a leftover"
    );
    p.restart();
    p.remote.trash_at("new.txt");
    p.run_clean();
    p.assert_no_temp_files();
}

// ---- FR-S9: error isolation ----

#[test]
fn one_failing_upload_does_not_stop_the_others_and_is_retried_next_run() {
    let mut p = Phone::new();
    for (k, v) in [("a.txt", "A"), ("b.txt", "B"), ("c.txt", "C")] {
        p.local.write(k, v);
    }
    p.on_remote(Box::new(|op, path| {
        if op == RemoteOp::Upload && path.is_some_and(|p| p.as_str() == "b.txt") {
            return fail("network down");
        }
        Ok(())
    }));
    let (_, report) = p.run();
    assert_eq!(outcome_of(&report, "Upload", "a.txt"), ActionOutcome::Done);
    assert_eq!(
        outcome_of(&report, "Upload", "b.txt"),
        ActionOutcome::Failed("network down".into())
    );
    assert_eq!(outcome_of(&report, "Upload", "c.txt"), ActionOutcome::Done);
    assert_eq!(
        p.remote.files().keys().cloned().collect::<Vec<_>>(),
        vec!["a.txt", "c.txt"]
    );
    assert!(p.base.entry("b.txt").is_none());
    p.restart();
    p.run_clean();
    p.assert_mirrored();
    p.assert_converged();
}

#[test]
fn failed_keep_both_rename_blocks_the_upload_and_download_of_the_same_paths() {
    let mut p = synced_phone(&[("doc.txt", "v1")], true);
    p.local.write("doc.txt", "local edit");
    p.remote.write("doc.txt", "drive edit");
    p.on_remote(Box::new(|op, path| {
        if op == RemoteOp::Move && path.is_some_and(|p| p.as_str() == "doc.txt") {
            return fail("rate limited");
        }
        Ok(())
    }));
    let (_, report) = p.run();
    let copy = copy_of("doc.txt");
    assert!(is_failed(&outcome_of(&report, "MoveRemote", &copy)));
    assert!(is_skipped(&outcome_of(&report, "Upload", "doc.txt")));
    assert!(is_skipped(&outcome_of(&report, "Download", &copy)));
    assert_eq!(
        p.remote.files().get("doc.txt"),
        Some(&vec!["drive edit".to_string()])
    );
    assert!(!p.remote.files().contains_key(&copy));
    assert_eq!(p.local.content("doc.txt").as_deref(), Some("local edit"));
    assert!(
        p.writes()
            .iter()
            .all(|w| !w.contains("Upload") && !w.contains("CommitTemp"))
    );
    p.restart();
    let (plan, _) = p.run_clean();
    assert_eq!(plan.conflicts[0].resolution, ConflictResolution::KeptBoth);
    assert_eq!(p.local.content("doc.txt").as_deref(), Some("local edit"));
    assert_eq!(p.local.content(&copy).as_deref(), Some("drive edit"));
    p.assert_mirrored();
    p.assert_converged();
}

#[test]
fn failed_base_write_after_an_upload_links_the_file_next_run_without_uploading_again() {
    let mut p = synced_phone(&[], true);
    p.local.write("a.txt", "A");
    let mut fired = false;
    p.base.set_before_commit(Some(Box::new(move |updates| {
        if !fired && !updates.is_empty() {
            fired = true;
            return fail("disk full");
        }
        Ok(())
    })));
    let (_, report) = p.run();
    assert!(is_failed(&outcome_of(&report, "Upload", "a.txt")));
    p.restart();
    let (plan, _) = p.run_clean();
    assert_eq!(p.transfers_of("a.txt"), vec![]);
    assert_eq!(plan.actions.len(), 1);
    assert!(matches!(plan.actions[0], SyncAction::Link { .. }));
    p.assert_mirrored();
    p.assert_converged();
}

// ---- FR-S10: crashes ----

#[test]
fn killed_before_the_third_upload_resumes_without_duplicates() {
    let mut p = Phone::new();
    let names: Vec<String> = (1..=5).map(|i| format!("photo{i}.jpg")).collect();
    for n in &names {
        p.local.write(n, &format!("bytes of {n}"));
    }
    let mut uploads = 0;
    p.on_remote(Box::new(move |op, _| {
        if op == RemoteOp::Upload {
            uploads += 1;
            if uploads == 3 {
                return killed();
            }
        }
        Ok(())
    }));
    p.crash();
    assert_eq!(
        p.remote.files().keys().cloned().collect::<Vec<_>>(),
        vec!["photo1.jpg", "photo2.jpg"]
    );
    assert_eq!(p.base.paths(), set(&["photo1.jpg", "photo2.jpg"]));
    p.restart();
    p.run_clean();
    assert_eq!(p.remote.files().keys().cloned().collect::<Vec<_>>(), names);
    p.assert_mirrored();
    p.assert_converged();
}

#[test]
fn killed_after_a_drive_folder_was_created_but_before_its_base_commit_reuses_the_folder() {
    let mut p = synced_phone(&[], true);
    p.local.write("Album/p1.jpg", "one");
    p.local.write("Album/p2.jpg", "two");
    p.kill_before_commit_of("Album");
    p.crash();
    assert_eq!(p.remote.folders(), set(&["Album"]));
    assert!(!p.base.paths().contains("Album"));
    p.restart();
    p.run_clean();
    assert_eq!(
        p.remote.lookup(&RelPath::of("Album")).unwrap().len(),
        1,
        "no duplicate Drive folder"
    );
    p.assert_mirrored();
    p.assert_converged();
}

#[test]
fn first_run_killed_before_its_first_base_commit_merges_on_the_next_run() {
    let mut p = Phone::new();
    p.local.write("Album/p1.jpg", "one");
    p.remote.write("drive.txt", "D");
    p.kill_before_commit_of("Album");
    p.crash();
    assert!(p.base.load().unwrap().is_none(), "still no base");
    assert_eq!(p.remote.folders(), set(&["Album"]));
    p.restart();
    p.run_clean();
    assert_eq!(
        p.remote.lookup(&RelPath::of("Album")).unwrap().len(),
        1,
        "no duplicate Drive folder"
    );
    assert_eq!(p.remote.trashed(), Vec::<String>::new());
    p.assert_mirrored();
    p.assert_converged();
}

#[test]
fn killed_between_upload_and_base_commit_links_next_run() {
    let mut p = synced_phone(&[("a.txt", "v1")], true);
    let id = p.remote.file_id("a.txt");
    p.local.write("a.txt", "v2");
    p.kill_before_commit_of("a.txt");
    p.crash();
    assert_eq!(p.remote.content("a.txt").as_deref(), Some("v2"));
    p.restart();
    let (plan, _) = p.run_clean();
    assert_eq!(p.transfers_of("a.txt"), vec![]);
    assert_eq!(plan.conflicts, vec![]);
    assert_eq!(p.remote.file_id("a.txt"), id);
    p.assert_mirrored();
    p.assert_converged();
}

#[test]
fn killed_between_download_commit_and_base_commit_links_next_run_without_a_conflict() {
    let mut p = synced_phone(&[("a.txt", "v1")], true);
    p.remote.write("a.txt", "drive v2");
    p.remote.write("b.txt", "drive new");
    p.kill_before_commit_of("a.txt");
    p.crash();
    assert_eq!(p.local.content("a.txt").as_deref(), Some("drive v2"));
    p.restart();
    let (plan, _) = p.run_clean();
    assert_eq!(p.transfers_of("a.txt"), vec![]);
    assert_eq!(plan.conflicts, vec![]);
    assert!(p.local.recycled().is_empty());
    p.assert_mirrored();
    p.assert_converged();
}

#[test]
fn killed_after_the_temp_file_was_written_retries_the_download_cleanly() {
    let mut p = synced_phone(&[], true);
    p.remote.write("new.txt", "drive");
    p.on_local(once(LocalOp::CommitTemp, "new.txt", killed));
    p.crash();
    assert!(!p.local.exists("new.txt"));
    p.restart();
    p.run_clean();
    assert_eq!(p.local.content("new.txt").as_deref(), Some("drive"));
    p.assert_no_temp_files();
    p.assert_mirrored();
    p.assert_converged();
}

#[test]
fn killed_in_the_middle_of_a_keep_both_keeps_both_versions_on_the_next_run() {
    let mut p = synced_phone(&[("doc.txt", "v1")], true);
    p.local.write("doc.txt", "local edit");
    p.remote.write("doc.txt", "drive edit");
    p.on_remote(once(RemoteOp::Upload, "doc.txt", killed));
    p.crash();
    assert_eq!(
        p.remote.files().get(&copy_of("doc.txt")),
        Some(&vec!["drive edit".to_string()])
    );
    p.restart();
    p.run_clean();
    assert_eq!(p.local.content("doc.txt").as_deref(), Some("local edit"));
    assert_eq!(
        p.local.content(&copy_of("doc.txt")).as_deref(),
        Some("drive edit")
    );
    p.assert_mirrored();
    p.assert_converged();
}

// ---- Moves ----

#[test]
fn local_rename_and_move_move_the_drive_file_without_uploading() {
    let p = synced_phone(&[("a.txt", "A"), ("b.txt", "B")], false);
    let id = p.remote.file_id("a.txt");
    p.local.rename("a.txt", "renamed.txt");
    p.run_clean();
    p.no_transfers();
    assert_eq!(p.remote.file_id("renamed.txt"), id);
    assert_eq!(p.remote.trashed(), Vec::<String>::new());
    p.assert_mirrored();
    p.assert_converged();

    p.local.rename("renamed.txt", "Archive/2026/a.txt");
    p.run_clean();
    p.no_transfers();
    assert_eq!(p.remote.file_id("Archive/2026/a.txt"), id);
    p.assert_mirrored();
    p.assert_converged();
}

#[test]
fn drive_rename_moves_the_local_file_without_downloading() {
    let p = synced_phone(&[("a.txt", "A"), ("b.txt", "B")], false);
    p.remote.rename("a.txt", "renamed.txt");
    p.run_clean();
    p.no_transfers();
    assert_eq!(p.local.content("renamed.txt").as_deref(), Some("A"));
    assert!(!p.local.exists("a.txt"));
    assert!(p.local.recycled().is_empty());
    p.assert_mirrored();
    p.assert_converged();
}

#[test]
fn folder_renames_converge_without_transfers() {
    let p = synced_phone(
        &[
            ("Trip/a.jpg", "aaa"),
            ("Trip/b.jpg", "bbbb"),
            ("keep.txt", "k"),
        ],
        false,
    );
    let ids: Vec<String> = ["Trip/a.jpg", "Trip/b.jpg"]
        .iter()
        .map(|f| p.remote.file_id(f))
        .collect();
    p.local.rename("Trip", "Trip 2026");
    p.run_clean();
    p.no_transfers();
    let moved: Vec<String> = ["Trip 2026/a.jpg", "Trip 2026/b.jpg"]
        .iter()
        .map(|f| p.remote.file_id(f))
        .collect();
    assert_eq!(moved, ids);
    assert_eq!(
        p.remote.trashed(),
        vec!["Trip"],
        "only the empty old folder"
    );
    p.assert_mirrored();
    p.assert_converged();

    let p = synced_phone(
        &[
            ("Trip/a.jpg", "aaa"),
            ("Trip/b.jpg", "bbbb"),
            ("keep.txt", "k"),
        ],
        false,
    );
    p.remote.rename("Trip", "Trip 2026");
    p.run_clean();
    p.no_transfers();
    assert_eq!(
        p.local.files(),
        map(&[
            ("Trip 2026/a.jpg", "aaa"),
            ("Trip 2026/b.jpg", "bbbb"),
            ("keep.txt", "k")
        ])
    );
    assert!(p.local.recycled().is_empty());
    p.assert_mirrored();
    p.assert_converged();
}

// ---- One-way pairs ----

#[test]
fn upload_only_backs_up_restores_and_never_touches_the_computer() {
    let backup = PairSettings {
        direction: SyncDirection::UploadOnly,
        ..PairSettings::default()
    };
    let mirrored = PairSettings {
        mirror_deletions: true,
        ..backup
    };
    let run_backup = |p: &Phone, s: PairSettings| {
        p.run_clean_s(s);
        assert_eq!(p.local_writes(), 0, "never writes locally");
        p.assert_converged_s(s);
    };
    let p = Phone::new();
    for n in ["a", "b", "c", "d"] {
        p.local.write(&format!("{n}.txt"), &n.to_uppercase());
    }
    p.remote.write("extra.txt", "E");
    p.remote.write("Extra/x.txt", "X");
    let local_before = p.local.files();
    run_backup(&p, backup);
    assert_eq!(p.local.files(), local_before);
    assert_eq!(p.remote.content("extra.txt").as_deref(), Some("E"));
    assert!(!p.local.exists("Extra"));
    // Destination edit: kept on Drive under a conflict name, the local version wins the path.
    p.remote.write("a.txt", "edited on the web");
    run_backup(&p, backup);
    assert_eq!(p.remote.content("a.txt").as_deref(), Some("A"));
    assert_eq!(
        p.remote.content(&copy_of("a.txt")).as_deref(),
        Some("edited on the web")
    );
    assert!(!p.local.exists(&copy_of("a.txt")));
    // Deleted from Drive: restored.
    p.remote.trash_at("b.txt");
    run_backup(&p, backup);
    assert_eq!(p.remote.content("b.txt").as_deref(), Some("B"));
    // Local delete without mirror: Drive keeps the backup.
    p.local.delete("c.txt");
    run_backup(&p, backup);
    assert_eq!(p.remote.content("c.txt").as_deref(), Some("C"));
    // Local delete with mirror: Drive trash.
    p.local.delete("d.txt");
    run_backup(&p, mirrored);
    assert!(!p.remote.files().contains_key("d.txt"));
    assert!(p.remote.trashed().contains(&"d.txt".to_string()));
    assert!(p.local.recycled().is_empty());
    p.assert_no_duplicates();
}

#[test]
fn download_only_mirrors_drive_restores_and_never_touches_drive() {
    let mirror = PairSettings {
        direction: SyncDirection::DownloadOnly,
        ..PairSettings::default()
    };
    let mirrored = PairSettings {
        mirror_deletions: true,
        ..mirror
    };
    let run_mirror = |p: &Phone, s: PairSettings| {
        p.run_clean_s(s);
        assert_eq!(p.remote_writes(), 0, "never writes to Drive");
        p.assert_converged_s(s);
    };
    let p = Phone::new();
    for n in ["a", "b", "c", "d"] {
        p.remote.write(&format!("{n}.txt"), &n.to_uppercase());
    }
    p.local.write("extra.txt", "E");
    p.local.write("Extra/x.txt", "X");
    let drive_before = p.remote.files();
    run_mirror(&p, mirror);
    assert_eq!(p.remote.files(), drive_before);
    let keys: std::collections::HashSet<String> = p.local.files().keys().cloned().collect();
    assert_eq!(
        keys,
        set(&[
            "a.txt",
            "b.txt",
            "c.txt",
            "d.txt",
            "extra.txt",
            "Extra/x.txt"
        ])
    );
    assert!(!p.remote.folders().contains("Extra"));
    p.local.write("a.txt", "edited on the phone");
    run_mirror(&p, mirror);
    assert_eq!(p.local.content("a.txt").as_deref(), Some("A"));
    assert_eq!(
        p.local.content(&copy_of("a.txt")).as_deref(),
        Some("edited on the phone")
    );
    p.local.delete("b.txt");
    run_mirror(&p, mirror);
    assert_eq!(p.local.content("b.txt").as_deref(), Some("B"));
    p.remote.trash_at("c.txt");
    run_mirror(&p, mirror);
    assert_eq!(p.local.content("c.txt").as_deref(), Some("C"));
    p.remote.trash_at("d.txt");
    run_mirror(&p, mirrored);
    assert!(!p.local.exists("d.txt"));
    assert_eq!(p.local.recycled(), map(&[("d.txt", "D")]));
    let mut expected = drive_before.clone();
    expected.remove("c.txt");
    expected.remove("d.txt");
    assert_eq!(p.remote.files(), expected);
}
