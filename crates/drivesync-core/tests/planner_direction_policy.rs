//! One-way pairs and conflict policies. Port of `SyncPlannerDirectionTest` and `SyncPlannerConflictPolicyTest`.
mod common;
use common::*;

fn a() -> RelPath {
    path("a.txt")
}
fn b1() -> Option<Vec<BaseEntry>> {
    Some(vec![base("a.txt", "v1")])
}
fn copy() -> RelPath {
    conflict_copy("a.txt")
}
fn up() -> PairSettings {
    settings(SyncDirection::UploadOnly, false)
}
fn up_mirror() -> PairSettings {
    settings(SyncDirection::UploadOnly, true)
}
fn down() -> PairSettings {
    settings(SyncDirection::DownloadOnly, false)
}
fn down_mirror() -> PairSettings {
    settings(SyncDirection::DownloadOnly, true)
}
fn with_policy(direction: SyncDirection, p: ConflictPolicy) -> PairSettings {
    PairSettings {
        direction,
        conflict_policy: p,
        ..PairSettings::default()
    }
}

// ---- Upload-only ----

#[test]
fn upload_only_basics() {
    let f = synced("a.txt", "v1");
    assert_nothing_to_do(&plan_ready_s(
        vec![f.local],
        vec![f.remote],
        Some(vec![f.base]),
        up(),
    ));

    let l = local_at("a.txt", "v1", EDITED_MTIME);
    let r = remote("a.txt", "v1");
    assert_eq!(
        plan_ready_s(vec![l.clone()], vec![r.clone()], b1(), up()).actions,
        vec![link(&a(), &l, &r)]
    );

    let l = local_at("a.txt", "v2", EDITED_MTIME);
    assert_eq!(
        plan_ready_s(vec![l.clone()], vec![r.clone()], b1(), up()).actions,
        vec![upload(&a(), &l, Some(&r))]
    );

    let l = local("a.txt", "v1");
    assert_eq!(
        plan_ready_s(vec![l.clone()], vec![], Some(vec![]), up()).actions,
        vec![upload(&a(), &l, None)]
    );
}

#[test]
fn upload_only_restores_a_file_deleted_on_drive() {
    let l = local("a.txt", "v1");
    let plan = plan_ready_s(vec![l.clone()], vec![], b1(), up());
    assert_eq!(plan.actions, vec![upload(&a(), &l, None)]);
    assert_eq!(plan.conflicts, vec![]);
    let edited = local_at("a.txt", "v2", EDITED_MTIME);
    assert_eq!(
        plan_ready_s(vec![edited.clone()], vec![], b1(), up()).actions,
        vec![upload(&a(), &edited, None)]
    );
}

#[test]
fn upload_only_leaves_drive_only_files_alone() {
    assert_nothing_to_do(&plan_ready_s(
        vec![],
        vec![remote("a.txt", "v1")],
        Some(vec![]),
        up(),
    ));
}

#[test]
fn upload_only_local_deletes() {
    assert_eq!(
        plan_ready_s(vec![], vec![remote("a.txt", "v1")], b1(), up()).actions,
        vec![forget(&a())]
    );
    let r = remote("a.txt", "v1");
    assert_eq!(
        plan_ready_s(vec![], vec![r.clone()], b1(), up_mirror()).actions,
        vec![trash(&a(), &r)]
    );
    // Mirror deletions never trashes a file edited on Drive.
    let edited = remote_v("a.txt", "v2", 2);
    let plan = plan_ready_s(vec![], vec![edited], b1(), up_mirror());
    assert_eq!(plan.actions, vec![forget(&a())]);
    assert_eq!(plan.conflicts, vec![]);
    assert_eq!(
        plan_ready_s(vec![], vec![], b1(), up_mirror()).actions,
        vec![forget(&a())]
    );
}

#[test]
fn upload_only_drive_edit_is_kept_as_a_copy_on_drive() {
    let l = local("a.txt", "v1");
    let r = remote_v("a.txt", "drive edit", 2);
    let plan = plan_ready_s(vec![l.clone()], vec![r.clone()], b1(), up());
    assert_eq!(
        plan.actions,
        vec![
            move_remote(&copy(), &a(), &r, MoveReason::ConflictCopy),
            upload(&a(), &l, None)
        ]
    );
    assert_eq!(
        plan.conflicts,
        vec![conflict(
            &a(),
            ConflictKind::DestinationModified,
            ConflictResolution::KeptBoth,
            Some(copy())
        )]
    );
}

#[test]
fn upload_only_edited_on_both_sides_keeps_the_drive_version_as_a_copy() {
    let l = local_at("a.txt", "phone edit", EDITED_MTIME);
    let r = remote_v("a.txt", "drive edit", 2);
    let plan = plan_ready_s(vec![l.clone()], vec![r.clone()], b1(), up());
    assert_eq!(
        plan.actions,
        vec![
            move_remote(&copy(), &a(), &r, MoveReason::ConflictCopy),
            upload(&a(), &l, None)
        ]
    );
    assert_eq!(
        plan.conflicts,
        vec![conflict(
            &a(),
            ConflictKind::BothModified,
            ConflictResolution::KeptBoth,
            Some(copy())
        )]
    );
}

#[test]
fn upload_only_new_on_both_sides() {
    let l = local("a.txt", "phone");
    let r = remote("a.txt", "drive");
    let plan = plan_ready_s(vec![l.clone()], vec![r.clone()], None, up());
    assert_eq!(
        plan.actions,
        vec![
            move_remote(&copy(), &a(), &r, MoveReason::ConflictCopy),
            upload(&a(), &l, None)
        ]
    );
    assert_eq!(
        plan.conflicts,
        vec![conflict(
            &a(),
            ConflictKind::BothNew,
            ConflictResolution::KeptBoth,
            Some(copy())
        )]
    );

    let l = local("a.txt", "same");
    let r = remote("a.txt", "same");
    assert_eq!(
        plan_ready_s(vec![l.clone()], vec![r.clone()], None, up()).actions,
        vec![link(&a(), &l, &r)]
    );

    let l = local_at("a.txt", "v2", EDITED_MTIME);
    let r = remote_v("a.txt", "v2", 2);
    assert_eq!(
        plan_ready_s(vec![l.clone()], vec![r.clone()], b1(), up()).actions,
        vec![link(&a(), &l, &r)]
    );
}

#[test]
fn upload_only_ask_leaves_a_diverged_destination_pending() {
    let r = remote_v("a.txt", "drive edit", 2);
    let plan = plan_ready_s(
        vec![local("a.txt", "v1")],
        vec![r],
        b1(),
        with_policy(SyncDirection::UploadOnly, ConflictPolicy::Ask),
    );
    assert_eq!(plan.actions, vec![]);
    assert_eq!(
        plan.conflicts,
        vec![conflict(
            &a(),
            ConflictKind::DestinationModified,
            ConflictResolution::Pending,
            None
        )]
    );
}

// ---- Download-only ----

#[test]
fn download_only_basics() {
    let f = synced("a.txt", "v1");
    assert_nothing_to_do(&plan_ready_s(
        vec![f.local],
        vec![f.remote],
        Some(vec![f.base]),
        down(),
    ));

    let l = local("a.txt", "v1");
    let r = remote_v("a.txt", "v2", 2);
    assert_eq!(
        plan_ready_s(vec![l.clone()], vec![r.clone()], b1(), down()).actions,
        vec![download(&a(), &r, Some(&l))]
    );

    let r = remote("a.txt", "v1");
    assert_eq!(
        plan_ready_s(vec![], vec![r.clone()], Some(vec![]), down()).actions,
        vec![download(&a(), &r, None)]
    );

    let plan = plan_ready_s(vec![], vec![r.clone()], b1(), down());
    assert_eq!(plan.actions, vec![download(&a(), &r, None)]);
    assert_eq!(plan.conflicts, vec![]);

    let r2 = remote_v("a.txt", "v2", 2);
    assert_eq!(
        plan_ready_s(vec![], vec![r2.clone()], b1(), down()).actions,
        vec![download(&a(), &r2, None)]
    );

    assert_nothing_to_do(&plan_ready_s(
        vec![local("a.txt", "v1")],
        vec![],
        Some(vec![]),
        down(),
    ));
}

#[test]
fn download_only_drive_deletes() {
    assert_eq!(
        plan_ready_s(vec![local("a.txt", "v1")], vec![], b1(), down()).actions,
        vec![forget(&a())]
    );
    let l = local("a.txt", "v1");
    assert_eq!(
        plan_ready_s(vec![l.clone()], vec![], b1(), down_mirror()).actions,
        vec![recycle(&a(), &l)]
    );
    let edited = local_at("a.txt", "v2", EDITED_MTIME);
    assert_eq!(
        plan_ready_s(vec![edited], vec![], b1(), down_mirror()).actions,
        vec![forget(&a())]
    );
}

#[test]
fn download_only_phone_edit_is_kept_as_a_local_copy() {
    let l = local_at("a.txt", "phone edit", EDITED_MTIME);
    let r = remote("a.txt", "v1");
    let plan = plan_ready_s(vec![l.clone()], vec![r.clone()], b1(), down());
    assert_eq!(
        plan.actions,
        vec![
            move_local(&copy(), &a(), &l, MoveReason::ConflictCopy, None),
            download(&a(), &r, None)
        ]
    );
    assert_eq!(
        plan.conflicts,
        vec![conflict(
            &a(),
            ConflictKind::DestinationModified,
            ConflictResolution::KeptBoth,
            Some(copy())
        )]
    );

    let r = remote_v("a.txt", "drive edit", 2);
    let plan = plan_ready_s(vec![l.clone()], vec![r.clone()], b1(), down());
    assert_eq!(
        plan.actions,
        vec![
            move_local(&copy(), &a(), &l, MoveReason::ConflictCopy, None),
            download(&a(), &r, None)
        ]
    );
    assert_eq!(
        plan.conflicts,
        vec![conflict(
            &a(),
            ConflictKind::BothModified,
            ConflictResolution::KeptBoth,
            Some(copy())
        )]
    );
}

#[test]
fn download_only_new_on_both_sides() {
    let l = local("a.txt", "phone");
    let r = remote("a.txt", "drive");
    let plan = plan_ready_s(vec![l.clone()], vec![r.clone()], None, down());
    assert_eq!(
        plan.actions,
        vec![
            move_local(&copy(), &a(), &l, MoveReason::ConflictCopy, None),
            download(&a(), &r, None)
        ]
    );
    assert_eq!(
        plan.conflicts,
        vec![conflict(
            &a(),
            ConflictKind::BothNew,
            ConflictResolution::KeptBoth,
            Some(copy())
        )]
    );
}

#[test]
fn download_only_ask_leaves_a_diverged_destination_pending() {
    let l = local_at("a.txt", "phone edit", EDITED_MTIME);
    let plan = plan_ready_s(
        vec![l],
        vec![remote("a.txt", "v1")],
        b1(),
        with_policy(SyncDirection::DownloadOnly, ConflictPolicy::Ask),
    );
    assert_eq!(plan.actions, vec![]);
    assert_eq!(
        plan.conflicts,
        vec![conflict(
            &a(),
            ConflictKind::DestinationModified,
            ConflictResolution::Pending,
            None
        )]
    );
}

#[test]
fn one_way_divergence_ignores_every_policy_except_ask() {
    for p in ALL_POLICIES
        .into_iter()
        .filter(|p| *p != ConflictPolicy::Ask)
    {
        let l = local_at("a.txt", "phone edit", 9_999);
        let r = remote_with(
            "a.txt",
            "drive edit",
            R {
                version: 2,
                modified_time: 1,
                ..R::default()
            },
        );
        assert_eq!(
            plan_ready_s(
                vec![l.clone()],
                vec![r.clone()],
                b1(),
                with_policy(SyncDirection::UploadOnly, p)
            )
            .actions,
            vec![
                move_remote(&copy(), &a(), &r, MoveReason::ConflictCopy),
                upload(&a(), &l, None)
            ],
            "{p:?}"
        );
        assert_eq!(
            plan_ready_s(
                vec![l.clone()],
                vec![r.clone()],
                b1(),
                with_policy(SyncDirection::DownloadOnly, p)
            )
            .actions,
            vec![
                move_local(&copy(), &a(), &l, MoveReason::ConflictCopy, None),
                download(&a(), &r, None)
            ],
            "{p:?}"
        );
    }
}

// ---- Conflict policies (two-way) ----

fn pl() -> LocalEntry {
    local_at("a.txt", "phone", 5_000)
}
fn pr() -> RemoteEntry {
    remote_with(
        "a.txt",
        "drive",
        R {
            version: 2,
            modified_time: 3_000,
            ..R::default()
        },
    )
}
fn both_modified(p: ConflictPolicy, l: &LocalEntry, r: &RemoteEntry) -> SyncPlan {
    plan_ready_s(vec![l.clone()], vec![r.clone()], b1(), policy(p))
}
fn assert_kept_both(plan: &SyncPlan, l: &LocalEntry, r: &RemoteEntry, kind: ConflictKind) {
    assert_eq!(
        plan.actions,
        vec![
            move_remote(&copy(), &a(), r, MoveReason::ConflictCopy),
            upload(&a(), l, None),
            download(&copy(), &r.with_path(copy()), None),
        ]
    );
    assert_eq!(
        plan.conflicts,
        vec![conflict(
            &a(),
            kind,
            ConflictResolution::KeptBoth,
            Some(copy())
        )]
    );
}

#[test]
fn keep_both_is_the_default() {
    assert_eq!(
        PairSettings::default().conflict_policy,
        ConflictPolicy::KeepBoth
    );
    assert_kept_both(
        &both_modified(ConflictPolicy::KeepBoth, &pl(), &pr()),
        &pl(),
        &pr(),
        ConflictKind::BothModified,
    );
}

#[test]
fn local_and_remote_wins() {
    let plan = both_modified(ConflictPolicy::LocalWins, &pl(), &pr());
    assert_eq!(plan.actions, vec![upload(&a(), &pl(), Some(&pr()))]);
    assert_eq!(
        plan.conflicts,
        vec![conflict(
            &a(),
            ConflictKind::BothModified,
            ConflictResolution::LocalWon,
            None
        )]
    );
    let plan = both_modified(ConflictPolicy::RemoteWins, &pl(), &pr());
    assert_eq!(plan.actions, vec![download(&a(), &pr(), Some(&pl()))]);
    assert_eq!(
        plan.conflicts,
        vec![conflict(
            &a(),
            ConflictKind::BothModified,
            ConflictResolution::RemoteWon,
            None
        )]
    );
}

#[test]
fn newest_wins() {
    let plan = both_modified(ConflictPolicy::NewestWins, &pl(), &pr());
    assert_eq!(plan.actions, vec![upload(&a(), &pl(), Some(&pr()))]);
    assert_eq!(
        plan.conflicts,
        vec![conflict(
            &a(),
            ConflictKind::BothModified,
            ConflictResolution::LocalWon,
            None
        )]
    );

    let newer = RemoteEntry {
        modified_time: 9_000,
        ..pr()
    };
    let plan = both_modified(ConflictPolicy::NewestWins, &pl(), &newer);
    assert_eq!(plan.actions, vec![download(&a(), &newer, Some(&pl()))]);
    assert_eq!(
        plan.conflicts,
        vec![conflict(
            &a(),
            ConflictKind::BothModified,
            ConflictResolution::RemoteWon,
            None
        )]
    );

    let tie = RemoteEntry {
        modified_time: pl().last_modified,
        ..pr()
    };
    assert_kept_both(
        &both_modified(ConflictPolicy::NewestWins, &pl(), &tie),
        &pl(),
        &tie,
        ConflictKind::BothModified,
    );
}

#[test]
fn ask_leaves_the_conflict_pending_with_no_actions() {
    let plan = both_modified(ConflictPolicy::Ask, &pl(), &pr());
    assert_eq!(plan.actions, vec![]);
    assert_eq!(
        plan.conflicts,
        vec![conflict(
            &a(),
            ConflictKind::BothModified,
            ConflictResolution::Pending,
            None
        )]
    );
}

#[test]
fn same_content_is_never_a_conflict() {
    for p in ALL_POLICIES {
        let same = local_at("a.txt", "drive", 5_000);
        let plan = both_modified(p, &same, &pr());
        assert_eq!(plan.actions, vec![link(&a(), &same, &pr())], "{p:?}");
        assert_eq!(plan.conflicts, vec![]);
    }
}

#[test]
fn both_new_under_each_policy() {
    let l = local_at("a.txt", "phone", 5_000);
    let r = remote_with(
        "a.txt",
        "drive",
        R {
            modified_time: 3_000,
            ..R::default()
        },
    );
    let plan = |p| plan_ready_s(vec![l.clone()], vec![r.clone()], None, policy(p));
    assert_kept_both(
        &plan(ConflictPolicy::KeepBoth),
        &l,
        &r,
        ConflictKind::BothNew,
    );
    assert_eq!(
        plan(ConflictPolicy::LocalWins).actions,
        vec![upload(&a(), &l, Some(&r))]
    );
    assert_eq!(
        plan(ConflictPolicy::LocalWins).conflicts[0].kind,
        ConflictKind::BothNew
    );
    assert_eq!(
        plan(ConflictPolicy::RemoteWins).actions,
        vec![download(&a(), &r, Some(&l))]
    );
    assert_eq!(
        plan(ConflictPolicy::NewestWins).actions,
        vec![upload(&a(), &l, Some(&r))]
    );
    let ask = plan(ConflictPolicy::Ask);
    assert_eq!(ask.actions, vec![]);
    assert_eq!(
        ask.conflicts,
        vec![conflict(
            &a(),
            ConflictKind::BothNew,
            ConflictResolution::Pending,
            None
        )]
    );
}

#[test]
fn modify_delete_keeps_the_modified_version_under_every_policy_but_ask() {
    for p in ALL_POLICIES
        .into_iter()
        .filter(|p| *p != ConflictPolicy::Ask)
    {
        let l = local_at("a.txt", "phone", 1);
        let plan = plan_ready_s(vec![l.clone()], vec![], b1(), policy(p));
        assert_eq!(plan.actions, vec![upload(&a(), &l, None)]);
        assert_eq!(
            plan.conflicts,
            vec![conflict(
                &a(),
                ConflictKind::LocalModifiedRemoteDeleted,
                ConflictResolution::KeptModified,
                None
            )]
        );

        let r = remote_with(
            "a.txt",
            "drive",
            R {
                version: 2,
                modified_time: 1,
                ..R::default()
            },
        );
        let plan = plan_ready_s(vec![], vec![r.clone()], b1(), policy(p));
        assert_eq!(plan.actions, vec![download(&a(), &r, None)]);
        assert_eq!(
            plan.conflicts,
            vec![conflict(
                &a(),
                ConflictKind::LocalDeletedRemoteModified,
                ConflictResolution::KeptModified,
                None
            )]
        );
    }
}

#[test]
fn ask_leaves_both_modify_delete_kinds_pending() {
    let l = local_at("a.txt", "phone", EDITED_MTIME);
    let r = remote_v("b.txt", "drive", 2);
    let plan = plan_ready_s(
        vec![l],
        vec![r],
        Some(vec![base("a.txt", "v1"), base("b.txt", "v1")]),
        policy(ConflictPolicy::Ask),
    );
    assert_eq!(plan.actions, vec![]);
    assert_eq!(
        plan.conflicts,
        vec![
            conflict(
                &a(),
                ConflictKind::LocalModifiedRemoteDeleted,
                ConflictResolution::Pending,
                None
            ),
            conflict(
                &path("b.txt"),
                ConflictKind::LocalDeletedRemoteModified,
                ConflictResolution::Pending,
                None
            ),
        ]
    );
}

#[test]
fn a_taken_conflict_name_gets_a_counter() {
    let l = local_at("a.txt", "phone", EDITED_MTIME);
    let r = remote_v("a.txt", "drive", 2);
    let existing = synced(copy().as_str(), "old copy");
    let plan = plan_ready(
        vec![l.clone(), existing.local],
        vec![r.clone(), existing.remote],
        Some(vec![base("a.txt", "v1"), existing.base]),
    );
    let second = conflict_copy_n("a.txt", 2);
    assert_eq!(
        plan.actions,
        vec![
            move_remote(&second, &a(), &r, MoveReason::ConflictCopy),
            upload(&a(), &l, None),
            download(&second, &r.with_path(second.clone()), None),
        ]
    );
}

#[test]
fn conflict_names_used_on_one_side_or_in_subfolders() {
    let plan = plan_ready(
        vec![local("a.txt", "phone")],
        vec![
            remote("a.txt", "drive"),
            remote(copy().as_str(), "drive-only"),
        ],
        None,
    );
    assert_eq!(
        plan.conflicts[0].conflict_copy,
        Some(conflict_copy_n("a.txt", 2))
    );

    let plan = plan_ready(
        vec![local_folder("d"), local("d/a.txt", "phone")],
        vec![remote_folder("d"), remote("d/a.txt", "drive")],
        None,
    );
    let sub = conflict_copy("d/a.txt");
    assert_eq!(sub, path(&format!("d/a ({STAMP_LABEL}).txt")));
    assert_eq!(plan.conflicts[0].conflict_copy, Some(sub));

    let plan = plan_ready(
        vec![local("a.txt", "p1"), local("a.md", "p2")],
        vec![remote("a.txt", "d1"), remote("a.md", "d2")],
        None,
    );
    let copies: Vec<Option<RelPath>> = plan
        .conflicts
        .iter()
        .map(|c| c.conflict_copy.clone())
        .collect();
    assert_eq!(
        copies,
        vec![Some(conflict_copy("a.md")), Some(conflict_copy("a.txt"))]
    );
}
