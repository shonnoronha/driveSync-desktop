//! Action order, Drive quirks (Google-native files, duplicate names, type clashes) and per-file answers.
//! Port of `SyncPlannerOrderTest`, `SyncPlannerRemoteQuirksTest` and `SyncPlannerResolutionTest`.
mod common;
use std::collections::HashMap;

use common::*;

fn a() -> RelPath {
    path("a.txt")
}

// ---- Order ----

#[test]
fn every_phase_appears_in_order() {
    let touched = local_at("touch.txt", "t", EDITED_MTIME);
    let deleted_on_drive = synced("d/x.txt", "x");
    let deleted_on_phone = synced("t.txt", "t");
    let plan = plan_ready(
        vec![
            local_folder("n"),
            local_folder("d"),
            local("moved.txt", "mv"),
            local_at("up.txt", "new", EDITED_MTIME),
            local("down.txt", "old"),
            touched,
            deleted_on_drive.local,
        ],
        vec![
            remote_folder("m"),
            remote("old.txt", "mv"),
            remote("up.txt", "old"),
            remote_v("down.txt", "new", 2),
            remote("touch.txt", "t"),
            deleted_on_phone.remote,
        ],
        Some(vec![
            base_folder("d"),
            base("old.txt", "mv"),
            base("up.txt", "old"),
            base("down.txt", "old"),
            base("gone.txt", "g"),
            base("touch.txt", "t"),
            deleted_on_drive.base,
            deleted_on_phone.base,
        ]),
    );
    assert_eq!(
        plan.summary(),
        vec![
            "CreateLocalFolder:m",
            "CreateRemoteFolder:n",
            "MoveRemote:moved.txt",
            "Upload:up.txt",
            "Download:down.txt",
            "ForgetBase:gone.txt",
            "Link:touch.txt",
            "RecycleLocal:d/x.txt",
            "RecycleLocal:d",
            "TrashRemote:t.txt",
        ]
    );
}

#[test]
fn deletes_are_deepest_first_across_both_sides() {
    let deep = synced("a/b/c/deep.txt", "1");
    let mid = synced("a/b/mid.txt", "2");
    let top = synced("top.txt", "3");
    let plan = plan_ready(
        vec![mid.local],
        vec![deep.remote, top.remote],
        Some(vec![deep.base, mid.base, top.base]),
    );
    assert_eq!(
        plan.summary(),
        vec![
            "TrashRemote:a/b/c/deep.txt",
            "RecycleLocal:a/b/mid.txt",
            "TrashRemote:top.txt"
        ]
    );
}

#[test]
fn within_a_phase_actions_are_sorted_by_path() {
    let mut files: Vec<LocalEntry> = ["c.txt", "a.txt", "b/z.txt", "b.txt"]
        .iter()
        .map(|p| local(p, p))
        .collect();
    files.push(local_folder("b"));
    let plan = plan_ready(files, vec![], Some(vec![]));
    assert_eq!(
        plan.summary(),
        vec![
            "CreateRemoteFolder:b",
            "Upload:a.txt",
            "Upload:b.txt",
            "Upload:b/z.txt",
            "Upload:c.txt"
        ]
    );
}

#[test]
fn delete_count_counts_file_deletes_only() {
    let x = synced("d/x.txt", "x");
    let plan = plan_ready(
        vec![local_folder("d"), x.local],
        vec![],
        Some(vec![base_folder("d"), x.base]),
    );
    assert_eq!(
        plan.actions
            .iter()
            .filter(|a| matches!(a, SyncAction::RecycleLocal { .. }))
            .count(),
        2
    );
    assert_eq!(plan.delete_count(), 1);
}

#[test]
fn the_planner_is_deterministic_regardless_of_input_order() {
    let local = vec![
        local("a.txt", "1"),
        local("b.txt", "2"),
        local_folder("d"),
        local("d/c.txt", "3"),
    ];
    let remote = vec![
        remote("e.txt", "4"),
        remote_folder("f"),
        remote("a.txt", "x"),
    ];
    let first = plan_ready(local.clone(), remote.clone(), None);
    let second = plan_ready(
        local.into_iter().rev().collect(),
        remote.into_iter().rev().collect(),
        None,
    );
    assert_eq!(first, second);
}

#[test]
fn paths_sort_by_utf16_like_the_phone() {
    // U+FF5E (BMP) sorts after U+1F600 (surrogate pair) in UTF-8 but before it in UTF-16.
    let mut v = vec![path("\u{FF5E}"), path("\u{1F600}")];
    v.sort();
    assert_eq!(v, vec![path("\u{1F600}"), path("\u{FF5E}")]);
    assert!("\u{1F600}" > "\u{FF5E}", "UTF-8 byte order is the opposite");
}

// ---- Google-native files ----

#[test]
fn google_native_files_are_skipped_and_never_acted_on() {
    for kind in [
        "document",
        "spreadsheet",
        "presentation",
        "shortcut",
        "form",
        "drawing",
    ] {
        let doc = google_native_kind("Plan", kind, "id:Plan");
        assert!(doc.is_google_native());
        let plan = plan_ready(vec![], vec![doc.clone()], Some(vec![]));
        assert_eq!(plan.actions, vec![]);
        assert_eq!(
            plan.skipped,
            vec![skipped(&doc.path, SkipReason::GoogleNative)]
        );
    }
    assert!(!remote_folder("d").is_google_native());
    assert!(!remote("a.txt", "x").is_google_native());
}

#[test]
fn google_native_files_are_skipped_in_every_direction() {
    for d in ALL_DIRECTIONS {
        let f = synced("a.txt", "x");
        let doc = google_native_kind("d/Sheet", "spreadsheet", "id:d/Sheet");
        let plan = plan_ready_s(
            vec![f.local, local_folder("d")],
            vec![f.remote, remote_folder("d"), doc.clone()],
            Some(vec![f.base, base_folder("d")]),
            settings(d, true),
        );
        assert_eq!(plan.actions, vec![], "{d:?}");
        assert_eq!(
            plan.skipped,
            vec![skipped(&doc.path, SkipReason::GoogleNative)]
        );
    }
}

#[test]
fn google_native_odds_and_ends() {
    let plan = plan_ready(
        vec![],
        vec![google_native("b"), google_native("a")],
        Some(vec![]),
    );
    assert_eq!(
        plan.skipped
            .iter()
            .map(|s| s.path.clone())
            .collect::<Vec<_>>(),
        vec![path("a"), path("b")]
    );

    let l = local("Plan", "bytes");
    assert_eq!(
        plan_ready(vec![l.clone()], vec![google_native("Plan")], Some(vec![])).actions,
        vec![upload(&l.path, &l, None)]
    );

    let plan = plan_ready(
        vec![local("a.txt", "phone")],
        vec![
            remote("a.txt", "drive"),
            google_native(conflict_copy("a.txt").as_str()),
        ],
        None,
    );
    assert_eq!(
        plan.conflicts[0].conflict_copy,
        Some(conflict_copy_n("a.txt", 2))
    );
}

// ---- Duplicates ----

fn r1() -> RemoteEntry {
    remote_id("a.txt", "one", "r1")
}
fn r2() -> RemoteEntry {
    remote_id("a.txt", "two", "r2")
}
fn copy() -> RelPath {
    conflict_copy("a.txt")
}

#[test]
fn without_a_base_the_lowest_id_keeps_the_name() {
    let plan = plan_ready(vec![], vec![r2(), r1()], Some(vec![]));
    assert_eq!(
        plan.actions,
        vec![
            move_remote(&copy(), &a(), &r2(), MoveReason::DuplicateRename),
            download(&copy(), &r2().with_path(copy()), None),
            download(&a(), &r1(), None),
        ]
    );
    assert_eq!(
        plan.conflicts,
        vec![conflict(
            &a(),
            ConflictKind::DuplicateRemoteName,
            ConflictResolution::KeptBoth,
            Some(copy())
        )]
    );
}

#[test]
fn the_file_known_to_the_base_keeps_the_name() {
    let l = local("a.txt", "two");
    let b = base_with("a.txt", "two", DEFAULT_MTIME, "r2", 1);
    let plan = plan_ready(vec![l], vec![r1(), r2()], Some(vec![b]));
    assert_eq!(
        plan.actions,
        vec![
            move_remote(&copy(), &a(), &r1(), MoveReason::DuplicateRename),
            download(&copy(), &r1().with_path(copy()), None)
        ]
    );
}

#[test]
fn a_base_id_matching_no_duplicate_falls_back_to_the_lowest_id() {
    let l = local("a.txt", "zero");
    let b = base_with("a.txt", "zero", DEFAULT_MTIME, "gone", 1);
    let plan = plan_ready(vec![l], vec![r2(), r1()], Some(vec![b]));
    let renames: Vec<&RemoteEntry> = plan
        .actions
        .iter()
        .filter_map(|a| {
            if let SyncAction::MoveRemote { remote, .. } = a {
                Some(remote)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(renames, vec![&r2()]);
}

#[test]
fn three_duplicates_get_two_distinct_copies() {
    let r3 = remote_id("a.txt", "three", "r3");
    let plan = plan_ready(vec![], vec![r3.clone(), r1(), r2()], Some(vec![]));
    let copy2 = conflict_copy_n("a.txt", 2);
    assert_eq!(
        plan.conflicts
            .iter()
            .map(|c| c.conflict_copy.clone())
            .collect::<Vec<_>>(),
        vec![Some(copy()), Some(copy2.clone())]
    );
    let expected = vec![
        move_remote(&copy(), &a(), &r2(), MoveReason::DuplicateRename),
        move_remote(&copy2, &a(), &r3, MoveReason::DuplicateRename),
        download(&copy(), &r2().with_path(copy()), None),
        download(&copy2, &r3.with_path(copy2.clone()), None),
        download(&a(), &r1(), None),
    ];
    assert_eq!(plan.actions.len(), 5);
    for e in &expected {
        assert!(plan.actions.contains(e), "missing {e:?}");
    }
}

#[test]
fn download_only_renames_duplicates_and_upload_only_leaves_them_alone() {
    let plan = plan_ready_s(
        vec![],
        vec![r1(), r2()],
        Some(vec![]),
        settings(SyncDirection::DownloadOnly, false),
    );
    assert_eq!(
        plan.actions
            .iter()
            .filter(|a| matches!(a, SyncAction::MoveRemote { .. }))
            .count(),
        1
    );
    assert_eq!(plan.conflicts[0].kind, ConflictKind::DuplicateRemoteName);

    let l = local("a.txt", "one");
    let b = base_with("a.txt", "one", DEFAULT_MTIME, "r1", 1);
    let plan = plan_ready_s(
        vec![l],
        vec![r1(), r2()],
        Some(vec![b]),
        settings(SyncDirection::UploadOnly, false),
    );
    assert_nothing_to_do(&plan);
    assert_eq!(
        plan.skipped,
        vec![skipped(&a(), SkipReason::DuplicateRemoteName)]
    );
}

#[test]
fn a_renamed_duplicate_does_not_count_as_the_primary_file_leaving() {
    let l = local("f/a.txt", "one");
    let p1 = remote_id("f/a.txt", "one", "r1");
    let p2 = remote_id("f/a.txt", "two", "r2");
    let plan = plan_ready(
        vec![local_folder("f"), l],
        vec![remote_folder("f"), p1, p2],
        Some(vec![
            base_folder("f"),
            base_with("f/a.txt", "one", DEFAULT_MTIME, "r1", 1),
        ]),
    );
    assert!(
        !plan
            .actions
            .iter()
            .any(|a| matches!(a, SyncAction::TrashRemote { .. })),
        "{:?}",
        plan.summary()
    );
    let renames: Vec<&RelPath> = plan
        .actions
        .iter()
        .filter_map(|a| {
            if let SyncAction::MoveRemote { path, .. } = a {
                Some(path)
            } else {
                None
            }
        })
        .collect();
    assert_eq!(renames.len(), 1);
    assert_eq!(renames[0].parent(), Some(path("f")));
}

#[test]
fn a_folder_and_a_file_with_one_name_on_drive_the_file_is_renamed() {
    let folder = remote_folder_id("x", "f1");
    let file = remote_id("x", "bytes", "f0");
    let x_copy = conflict_copy("x");
    let plan = plan_ready(vec![], vec![file.clone(), folder], Some(vec![]));
    assert_eq!(
        plan.actions,
        vec![
            create_local_folder(&path("x")),
            move_remote(&x_copy, &path("x"), &file, MoveReason::DuplicateRename),
            download(&x_copy, &file.with_path(x_copy.clone()), None),
        ]
    );
}

#[test]
fn children_of_a_hidden_duplicate_folder_are_never_planned_under_a_file() {
    let f = synced("x", "bytes");
    let remote_file = remote_id("x", "bytes", "id:x");
    let plan = plan_ready(
        vec![f.local],
        vec![
            remote_file,
            remote_folder_id("x", "zz-folder"),
            remote("x/inner.txt", "i"),
        ],
        Some(vec![f.base]),
    );
    assert!(
        !plan
            .actions
            .iter()
            .any(|a| path("x").is_ancestor_of(a.path())),
        "{:?}",
        plan.summary()
    );
}

#[test]
fn mirrored_folder_delete_keeps_a_folder_holding_a_skipped_duplicate() {
    let p1 = remote_id("f/a.txt", "one", "r1");
    let p2 = remote_id("f/a.txt", "two", "r2");
    let rf = remote_folder("f");
    let plan = plan_ready_s(
        vec![],
        vec![rf.clone(), p1, p2],
        Some(vec![
            base_folder("f"),
            base_with("f/a.txt", "one", DEFAULT_MTIME, "r1", 1),
        ]),
        settings(SyncDirection::UploadOnly, true),
    );
    assert!(
        !plan.actions.contains(&trash(&path("f"), &rf)),
        "{:?}",
        plan.summary()
    );
}

// ---- Type mismatches ----

fn pending_mismatch(p: &str) -> Vec<Conflict> {
    vec![conflict(
        &path(p),
        ConflictKind::TypeMismatch,
        ConflictResolution::Pending,
        None,
    )]
}

#[test]
fn type_mismatches_are_pending_and_nothing_is_planned_below_them() {
    let plan = plan_ready(
        vec![local("x", "bytes")],
        vec![
            remote_folder("x"),
            remote("x/y.txt", "y"),
            remote_folder("x/sub"),
        ],
        None,
    );
    assert_eq!(plan.actions, vec![]);
    assert_eq!(plan.conflicts, pending_mismatch("x"));

    let f = synced("x", "bytes");
    let plan = plan_ready(
        vec![local_folder("x"), local("x/new.txt", "n")],
        vec![f.remote],
        Some(vec![f.base]),
    );
    assert_eq!(plan.actions, vec![]);
    assert_eq!(plan.conflicts, pending_mismatch("x"));

    let plan = plan_ready(
        vec![local_folder("x")],
        vec![remote("x", "bytes")],
        Some(vec![base_folder("x")]),
    );
    assert_eq!(plan.actions, vec![]);
    assert_eq!(plan.conflicts, pending_mismatch("x"));
}

#[test]
fn a_mismatch_does_not_block_its_siblings() {
    let sibling = local("x2.txt", "s");
    let plan = plan_ready(
        vec![local("x", "bytes"), sibling.clone()],
        vec![remote_folder("x")],
        None,
    );
    assert_eq!(plan.actions, vec![upload(&sibling.path, &sibling, None)]);
    assert_eq!(plan.conflicts.len(), 1);
    assert_eq!(plan.conflicts[0].kind, ConflictKind::TypeMismatch);
}

// ---- Per-file answers ----

fn ask() -> PairSettings {
    policy(ConflictPolicy::Ask)
}

fn answered(
    local: Vec<LocalEntry>,
    remote: Vec<RemoteEntry>,
    base: Vec<BaseEntry>,
    s: PairSettings,
    answers: &[(&str, ConflictPolicy)],
) -> SyncPlan {
    let resolutions: HashMap<RelPath, ConflictPolicy> =
        answers.iter().map(|(p, c)| (path(p), *c)).collect();
    plan_ready_with(
        local,
        remote,
        Some(base),
        PlanArgs {
            settings: s,
            resolutions,
            ..PlanArgs::default()
        },
    )
}

#[test]
fn an_answer_resolves_its_file_and_leaves_the_others_pending() {
    let la = local_at("a.txt", "phone a", 5_000);
    let ra = remote_v("a.txt", "drive a", 2);
    let lb = local_at("b.txt", "phone b", 5_000);
    let rb = remote_v("b.txt", "drive b", 2);
    let plan = answered(
        vec![la.clone(), lb],
        vec![ra.clone(), rb],
        vec![base("a.txt", "v1"), base("b.txt", "v1")],
        ask(),
        &[("a.txt", ConflictPolicy::LocalWins)],
    );
    assert_eq!(plan.actions, vec![upload(&a(), &la, Some(&ra))]);
    let res: HashMap<RelPath, ConflictResolution> = plan
        .conflicts
        .iter()
        .map(|c| (c.path.clone(), c.resolution))
        .collect();
    assert_eq!(res[&a()], ConflictResolution::LocalWon);
    assert_eq!(res[&path("b.txt")], ConflictResolution::Pending);
}

#[test]
fn answers_override_the_policy() {
    let l = local_at("a.txt", "phone", 5_000);
    let r = remote_v("a.txt", "drive", 2);
    let plan = answered(
        vec![l.clone()],
        vec![r.clone()],
        vec![base("a.txt", "v1")],
        ask(),
        &[("a.txt", ConflictPolicy::RemoteWins)],
    );
    assert_eq!(plan.actions, vec![download(&a(), &r, Some(&l))]);

    let edited = local_at("a.txt", "edited", 5_000);
    let plan = answered(
        vec![edited],
        vec![],
        vec![base("a.txt", "v1")],
        ask(),
        &[("a.txt", ConflictPolicy::KeepBoth)],
    );
    assert_eq!(
        plan.conflicts[0].resolution,
        ConflictResolution::KeptModified
    );

    let up_ask = PairSettings {
        direction: SyncDirection::UploadOnly,
        ..ask()
    };
    let plan = answered(
        vec![l.clone()],
        vec![r.clone()],
        vec![base("a.txt", "v1")],
        up_ask,
        &[("a.txt", ConflictPolicy::KeepBoth)],
    );
    assert_eq!(plan.conflicts[0].resolution, ConflictResolution::KeptBoth);
    assert!(!plan.actions.is_empty());

    let plan = answered(
        vec![l],
        vec![r],
        vec![base("a.txt", "v1")],
        PairSettings::default(),
        &[("a.txt", ConflictPolicy::Ask)],
    );
    assert_eq!(plan.conflicts[0].resolution, ConflictResolution::Pending);
}
