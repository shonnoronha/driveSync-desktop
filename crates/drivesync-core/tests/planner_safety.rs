//! Safety rules owned by the planner: 1, 3, 6, 7, 8, 9, 10. Port of `SyncPlannerSafetyTest`.
mod common;
use common::*;

fn f() -> Synced {
    synced("a.txt", "v1")
}

fn input(
    local: Snapshot<LocalEntry>,
    remote: Snapshot<RemoteEntry>,
    base: Option<BaseSnapshot>,
) -> PlanInput {
    PlanInput {
        local,
        remote,
        base,
        settings: PairSettings::default(),
        conflict_stamp: test_stamp(),
        deletions_confirmed: false,
        resolutions: Default::default(),
    }
}

fn with_base() -> Option<BaseSnapshot> {
    Some(BaseSnapshot {
        entries: vec![f().base],
    })
}

fn run(i: PlanInput) -> PlanResult {
    plan(&i).unwrap()
}

// ---- Rule 1: unreachable ----

#[test]
fn unreachable_local_folder_pauses_the_pair() {
    let r = run(input(
        Snapshot::Unavailable("SD card removed".into()),
        Snapshot::Available(vec![f().remote]),
        with_base(),
    ));
    assert_eq!(
        paused(r),
        PauseReason::LocalUnreachable("SD card removed".into())
    );
}

#[test]
fn unreachable_drive_folder_pauses_the_pair() {
    let r = run(input(
        Snapshot::Available(vec![f().local]),
        Snapshot::Unavailable("trashed".into()),
        with_base(),
    ));
    assert_eq!(paused(r), PauseReason::RemoteUnreachable("trashed".into()));
}

#[test]
fn unreachable_side_pauses_even_without_a_base() {
    let r = run(input(
        Snapshot::Unavailable("x".into()),
        Snapshot::Available(vec![]),
        None,
    ));
    assert_eq!(paused(r), PauseReason::LocalUnreachable("x".into()));
}

#[test]
fn both_unreachable_reports_the_local_side_first() {
    let r = run(input(
        Snapshot::Unavailable("l".into()),
        Snapshot::Unavailable("r".into()),
        with_base(),
    ));
    assert_eq!(paused(r), PauseReason::LocalUnreachable("l".into()));
}

// ---- Rule 1: suddenly empty ----

#[test]
fn local_side_with_no_files_while_the_base_has_files_pauses() {
    assert_eq!(
        paused(plan_of(vec![], vec![f().remote], Some(vec![f().base]))),
        PauseReason::LocalSuddenlyEmpty
    );
}

#[test]
fn local_side_with_only_folders_counts_as_empty() {
    let r = plan_of(
        vec![local_folder("d")],
        vec![f().remote, remote_folder("d")],
        Some(vec![f().base]),
    );
    assert_eq!(paused(r), PauseReason::LocalSuddenlyEmpty);
}

#[test]
fn local_side_with_only_ignored_files_counts_as_empty() {
    let r = plan_of(
        vec![local("x.tmp", "t")],
        vec![f().remote],
        Some(vec![f().base]),
    );
    assert_eq!(paused(r), PauseReason::LocalSuddenlyEmpty);
}

#[test]
fn drive_side_with_no_files_while_the_base_has_files_pauses() {
    assert_eq!(
        paused(plan_of(vec![f().local], vec![], Some(vec![f().base]))),
        PauseReason::RemoteSuddenlyEmpty
    );
}

#[test]
fn drive_side_with_only_google_native_files_counts_as_empty() {
    let r = plan_of(
        vec![f().local],
        vec![google_native("Doc")],
        Some(vec![f().base]),
    );
    assert_eq!(paused(r), PauseReason::RemoteSuddenlyEmpty);
}

#[test]
fn both_sides_empty_with_a_base_of_files_pauses_on_the_local_side() {
    assert_eq!(
        paused(plan_of(vec![], vec![], Some(vec![f().base]))),
        PauseReason::LocalSuddenlyEmpty
    );
}

#[test]
fn a_base_of_folders_only_never_pauses() {
    let plan = ready(plan_of(vec![], vec![], Some(vec![base_folder("d")])));
    assert_eq!(plan.actions, vec![forget(&path("d"))]);
}

#[test]
fn empty_sides_with_an_empty_base_are_fine() {
    assert_nothing_to_do(&ready(plan_of(vec![], vec![], Some(vec![]))));
}

#[test]
fn first_sync_into_an_empty_local_folder_is_not_suddenly_empty() {
    let r = f().remote;
    let plan = ready(plan_of(vec![], vec![r.clone()], None));
    assert_eq!(plan.actions, vec![download(&r.path, &r, None)]);
}

#[test]
fn suddenly_empty_applies_to_every_direction() {
    for d in ALL_DIRECTIONS {
        let r = plan_of_s(
            vec![f().local],
            vec![],
            Some(vec![f().base]),
            settings(d, true),
        );
        assert_eq!(paused(r), PauseReason::RemoteSuddenlyEmpty, "{d:?}");
    }
}

// ---- Rule 3: no cross-side clocks ----

#[test]
fn drive_modified_time_far_in_the_future_or_past_with_unchanged_md5_does_nothing() {
    for mt in [i64::MAX, 0] {
        let r = remote_with(
            "a.txt",
            "v1",
            R {
                modified_time: mt,
                ..R::default()
            },
        );
        assert_nothing_to_do(&plan_ready(vec![f().local], vec![r], Some(vec![f().base])));
    }
}

#[test]
fn local_clock_jumping_back_with_unchanged_content_only_refreshes_the_base() {
    let l = local_at("a.txt", "v1", 1);
    let plan = plan_ready(vec![l.clone()], vec![f().remote], Some(vec![f().base]));
    assert_eq!(plan.actions, vec![link(&l.path, &l, &f().remote)]);
}

#[test]
fn a_newer_local_mtime_does_not_beat_a_real_drive_edit() {
    let l = local("a.txt", "v1");
    let r = remote_with(
        "a.txt",
        "v2",
        R {
            version: 2,
            modified_time: 0,
            ..R::default()
        },
    );
    let plan = plan_ready(vec![l.clone()], vec![r.clone()], Some(vec![f().base]));
    assert_eq!(plan.actions, vec![download(&r.path, &r, Some(&l))]);
}

#[test]
fn an_older_local_edit_still_uploads_over_a_drive_file_with_a_future_timestamp() {
    let l = local_at("a.txt", "v2", 10);
    let r = remote_with(
        "a.txt",
        "v1",
        R {
            modified_time: i64::MAX,
            ..R::default()
        },
    );
    let plan = plan_ready(vec![l.clone()], vec![r.clone()], Some(vec![f().base]));
    assert_eq!(plan.actions, vec![upload(&l.path, &l, Some(&r))]);
}

#[test]
fn both_edited_default_policy_keeps_both_whatever_the_timestamps_say() {
    let l = local_at("a.txt", "mine", i64::MAX);
    let r = remote_with(
        "a.txt",
        "theirs",
        R {
            version: 2,
            modified_time: 0,
            ..R::default()
        },
    );
    let plan = plan_ready(vec![l], vec![r], Some(vec![f().base]));
    assert_eq!(plan.conflicts.len(), 1);
    assert_eq!(plan.conflicts[0].resolution, ConflictResolution::KeptBoth);
}

// ---- Rule 6: ignored files ----

#[test]
fn temp_and_partial_files_are_invisible_on_both_sides() {
    let local = vec![
        local(".a.txt.drivesync-part", "half"),
        local("b.crdownload", "half"),
        local("~$lock.docx", "lock"),
        local(".thumbnails/t.jpg", "thumb"),
        local(".trashed-123-old.jpg", "old"),
        local(".drivesync-recycle/a.txt", "recycled"),
    ];
    let remote = vec![
        remote("c.tmp", "x"),
        remote("d.part", "y"),
        remote(".thumbnails/u.jpg", "z"),
    ];
    assert_nothing_to_do(&plan_ready(local, remote, Some(vec![])));
}

#[test]
fn an_ignored_temp_file_next_to_a_real_one_does_not_disturb_the_real_file() {
    let temp = local(".a.txt.drivesync-part", "half");
    assert_nothing_to_do(&plan_ready(
        vec![f().local, temp],
        vec![f().remote],
        Some(vec![f().base]),
    ));
}

#[test]
fn an_ignored_folder_is_not_created_on_the_other_side() {
    assert_nothing_to_do(&plan_ready(vec![local_folder(".thumbnails")], vec![], None));
}

// ---- Rule 7: no base ----

#[test]
fn no_base_merges_both_sides_without_any_delete() {
    let only_local = local("l.txt", "L");
    let only_remote = remote("r.txt", "R");
    let same = synced("same.txt", "S");
    let plan = ready(plan_of(
        vec![only_local.clone(), same.local.clone(), local_folder("ld")],
        vec![
            only_remote.clone(),
            same.remote.clone(),
            remote_folder("rd"),
        ],
        None,
    ));
    assert_eq!(
        plan.actions,
        vec![
            create_remote_folder(&path("ld")),
            create_local_folder(&path("rd")),
            upload(&only_local.path, &only_local, None),
            download(&only_remote.path, &only_remote, None),
            link(&same.local.path, &same.local, &same.remote),
        ]
    );
    assert_eq!(plan.conflicts, vec![]);
}

#[test]
fn no_base_never_deletes_even_with_mirror_deletions() {
    for d in ALL_DIRECTIONS {
        let plan = ready(plan_of_s(
            vec![local("l.txt", "L"), local("both.txt", "mine")],
            vec![remote("r.txt", "R"), remote("both.txt", "theirs")],
            None,
            settings(d, true),
        ));
        assert!(
            !plan.actions.iter().any(|a| a.is_delete()),
            "{:?}",
            plan.summary()
        );
    }
}

#[test]
fn no_base_never_deletes_under_any_conflict_policy() {
    for p in ALL_POLICIES {
        let plan = ready(plan_of_s(
            vec![local_at("both.txt", "mine", 5)],
            vec![remote_with(
                "both.txt",
                "theirs",
                R {
                    modified_time: 9,
                    ..R::default()
                },
            )],
            None,
            policy(p),
        ));
        assert!(
            !plan.actions.iter().any(|a| a.is_delete()),
            "{:?}",
            plan.summary()
        );
    }
}

#[test]
fn an_empty_base_snapshot_behaves_like_a_first_sync() {
    let l = local("l.txt", "L");
    assert_eq!(
        ready(plan_of(vec![l.clone()], vec![], Some(vec![]))).actions,
        vec![upload(&l.path, &l, None)]
    );
}

// ---- Rule 8: direction ----

fn g() -> Synced {
    synced("b.txt", "v1")
}

#[test]
fn upload_only_keeps_the_drive_copy_of_a_local_delete() {
    let plan = plan_ready_s(
        vec![g().local],
        vec![f().remote, g().remote],
        Some(vec![f().base, g().base]),
        settings(SyncDirection::UploadOnly, false),
    );
    assert_eq!(plan.actions, vec![forget(&f().base.path)]);
}

#[test]
fn upload_only_with_mirror_deletions_trashes_on_drive() {
    let plan = plan_ready_s(
        vec![g().local],
        vec![f().remote, g().remote],
        Some(vec![f().base, g().base]),
        settings(SyncDirection::UploadOnly, true),
    );
    assert_eq!(plan.actions, vec![trash(&f().remote.path, &f().remote)]);
}

#[test]
fn download_only_keeps_the_local_copy_of_a_drive_delete() {
    let plan = plan_ready_s(
        vec![f().local, g().local],
        vec![g().remote],
        Some(vec![f().base, g().base]),
        settings(SyncDirection::DownloadOnly, false),
    );
    assert_eq!(plan.actions, vec![forget(&f().base.path)]);
}

#[test]
fn download_only_with_mirror_deletions_recycles_locally() {
    let plan = plan_ready_s(
        vec![f().local, g().local],
        vec![g().remote],
        Some(vec![f().base, g().base]),
        settings(SyncDirection::DownloadOnly, true),
    );
    assert_eq!(plan.actions, vec![recycle(&f().local.path, &f().local)]);
}

#[test]
fn two_way_propagates_deletes_regardless_of_the_mirror_flag() {
    let plan = plan_ready(
        vec![g().local],
        vec![f().remote, g().remote],
        Some(vec![f().base, g().base]),
    );
    assert_eq!(plan.actions, vec![trash(&f().remote.path, &f().remote)]);
}

// ---- Rule 9: mass-delete guard ----

fn names(n: usize) -> Vec<String> {
    (0..n).map(|i| format!("f{i:03}.bin")).collect()
}

fn local_deletes(
    total: usize,
    deleted_locally: usize,
    s: PairSettings,
    confirmed: bool,
) -> PlanResult {
    let files: Vec<Synced> = names(total).iter().map(|n| synced(n, n)).collect();
    plan_of_with(
        files
            .iter()
            .skip(deleted_locally)
            .map(|f| f.local.clone())
            .collect(),
        files.iter().map(|f| f.remote.clone()).collect(),
        Some(files.iter().map(|f| f.base.clone()).collect()),
        PlanArgs {
            settings: s,
            deletions_confirmed: confirmed,
            ..PlanArgs::default()
        },
    )
}

fn confirmation(r: PlanResult) -> (SyncPlan, usize, usize) {
    match r {
        PlanResult::NeedsDeleteConfirmation {
            plan,
            delete_count,
            pair_file_count,
        } => (plan, delete_count, pair_file_count),
        other => panic!("expected NeedsDeleteConfirmation, got {other:?}"),
    }
}

#[test]
fn more_than_20_files_and_more_than_10_percent_asks_first() {
    let (plan, deletes, total) =
        confirmation(local_deletes(100, 21, PairSettings::default(), false));
    assert_eq!(deletes, 21);
    assert_eq!(total, 100);
    assert_eq!(
        plan.actions
            .iter()
            .filter(|a| matches!(a, SyncAction::TrashRemote { .. }))
            .count(),
        21
    );
    assert_eq!(plan.delete_count(), 21);
}

#[test]
fn guard_thresholds() {
    let d = PairSettings::default();
    assert_eq!(ready(local_deletes(100, 20, d, false)).delete_count(), 20);
    assert_eq!(ready(local_deletes(100, 21, d, true)).delete_count(), 21);
    assert_eq!(ready(local_deletes(210, 21, d, false)).delete_count(), 21);
    confirmation(local_deletes(209, 21, d, false));
    assert_eq!(ready(local_deletes(1_000, 50, d, false)).delete_count(), 50);
}

#[test]
fn deletes_on_both_sides_add_up() {
    let files: Vec<Synced> = names(100).iter().map(|n| synced(n, n)).collect();
    let result = plan_of(
        files.iter().skip(11).map(|f| f.local.clone()).collect(),
        files
            .iter()
            .take(11)
            .chain(files.iter().skip(22))
            .map(|f| f.remote.clone())
            .collect(),
        Some(files.iter().map(|f| f.base.clone()).collect()),
    );
    let (plan, deletes, _) = confirmation(result);
    assert_eq!(deletes, 22);
    assert_eq!(
        plan.actions
            .iter()
            .filter(|a| matches!(a, SyncAction::RecycleLocal { .. }))
            .count(),
        11
    );
}

#[test]
fn folder_deletes_are_not_counted_and_base_folders_are_not_pair_files() {
    let files: Vec<Synced> = names(10).iter().map(|n| synced(n, n)).collect();
    let folders: Vec<String> = (0..30).map(|i| format!("dir{i}")).collect();
    let s = PairSettings {
        mass_delete_guard: MassDeleteGuard {
            min_files: 0,
            min_fraction: 0.0,
        },
        ..PairSettings::default()
    };
    let plan = ready(plan_of_s(
        files.iter().map(|f| f.local.clone()).collect(),
        files
            .iter()
            .map(|f| f.remote.clone())
            .chain(folders.iter().map(|d| remote_folder(d)))
            .collect(),
        Some(
            files
                .iter()
                .map(|f| f.base.clone())
                .chain(folders.iter().map(|d| base_folder(d)))
                .collect(),
        ),
        s,
    ));
    assert_eq!(
        plan.actions
            .iter()
            .filter(|a| matches!(a, SyncAction::TrashRemote { .. }))
            .count(),
        30
    );
    assert_eq!(plan.delete_count(), 0);
}

#[test]
fn custom_thresholds_are_honoured() {
    let strict = PairSettings {
        mass_delete_guard: MassDeleteGuard {
            min_files: 2,
            min_fraction: 0.0,
        },
        ..PairSettings::default()
    };
    let (_, deletes, _) = confirmation(local_deletes(100, 3, strict, false));
    assert_eq!(deletes, 3);
    assert_eq!(
        ready(local_deletes(100, 2, strict, false)).delete_count(),
        2
    );
}

#[test]
fn kept_modify_delete_conflicts_are_not_deletes() {
    let files: Vec<Synced> = names(100).iter().map(|n| synced(n, n)).collect();
    let mut local: Vec<LocalEntry> = files
        .iter()
        .take(30)
        .map(|f| local_at(f.local.path.as_str(), "edited", EDITED_MTIME))
        .collect();
    local.extend(files.iter().skip(30).map(|f| f.local.clone()));
    let result = plan_of(
        local,
        files.iter().skip(30).map(|f| f.remote.clone()).collect(),
        Some(files.iter().map(|f| f.base.clone()).collect()),
    );
    assert_eq!(ready(result).delete_count(), 0);
}

// ---- Rule 10: trash, never delete ----

#[test]
fn local_delete_becomes_drive_trash_and_drive_delete_becomes_local_recycle() {
    let g = synced("b.txt", "v1");
    let plan = plan_ready(
        vec![g.local.clone()],
        vec![f().remote],
        Some(vec![f().base, g.base]),
    );
    assert_eq!(
        plan.actions,
        vec![
            trash(&f().remote.path, &f().remote),
            recycle(&g.local.path, &g.local)
        ]
    );
    assert_eq!(plan.delete_count(), 2);
}
