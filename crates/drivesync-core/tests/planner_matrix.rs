//! PRD 3.3 decision matrix, row by row, for a TWO_WAY pair with the default (keep-both) policy.
//! Port of `SyncPlannerMatrixTest`.
mod common;
use common::*;

fn a() -> RelPath {
    path("a.txt")
}
fn b1() -> Option<Vec<BaseEntry>> {
    Some(vec![base("a.txt", "v1")])
}

#[test]
fn unchanged_unchanged_does_nothing() {
    let f = synced("a.txt", "v1");
    assert_nothing_to_do(&plan_ready(
        vec![f.local],
        vec![f.remote],
        Some(vec![f.base]),
    ));
}

#[test]
fn touched_local_file_with_the_same_hash_only_refreshes_the_base() {
    let l = local_at("a.txt", "v1", EDITED_MTIME);
    let r = remote("a.txt", "v1");
    let plan = plan_ready(vec![l.clone()], vec![r.clone()], b1());
    assert_eq!(plan.actions, vec![link(&a(), &l, &r)]);
    assert_eq!(plan.conflicts, vec![]);
}

#[test]
fn new_drive_version_with_the_same_md5_only_refreshes_the_base() {
    let l = local("a.txt", "v1");
    let r = remote_v("a.txt", "v1", 7);
    assert_eq!(
        plan_ready(vec![l.clone()], vec![r.clone()], b1()).actions,
        vec![link(&a(), &l, &r)]
    );
}

#[test]
fn drive_file_replaced_by_a_new_id_with_the_same_content_only_refreshes_the_base() {
    let l = local("a.txt", "v1");
    let r = remote_id("a.txt", "v1", "replacement");
    assert_eq!(
        plan_ready(vec![l.clone()], vec![r.clone()], b1()).actions,
        vec![link(&a(), &l, &r)]
    );
}

#[test]
fn modified_locally_uploads_over_the_drive_file() {
    let l = local_at("a.txt", "v2", EDITED_MTIME);
    let r = remote("a.txt", "v1");
    let plan = plan_ready(vec![l.clone()], vec![r.clone()], b1());
    assert_eq!(plan.actions, vec![upload(&a(), &l, Some(&r))]);
    assert_eq!(plan.conflicts, vec![]);
}

#[test]
fn modified_locally_without_a_hash_still_uploads() {
    let l = local_unhashed("a.txt", "v2", EDITED_MTIME);
    let r = remote("a.txt", "v1");
    assert_eq!(
        plan_ready(vec![l.clone()], vec![r.clone()], b1()).actions,
        vec![upload(&a(), &l, Some(&r))]
    );
}

#[test]
fn new_local_file_uploads_as_a_new_drive_file() {
    let l = local("a.txt", "v1");
    assert_eq!(
        plan_ready(vec![l.clone()], vec![], Some(vec![])).actions,
        vec![upload(&a(), &l, None)]
    );
}

#[test]
fn new_local_file_in_a_nested_folder_that_exists_on_both_sides() {
    let l = local("d/a.txt", "v1");
    let plan = plan_ready(
        vec![local_folder("d"), l.clone()],
        vec![remote_folder("d")],
        Some(vec![base_folder("d")]),
    );
    assert_eq!(plan.actions, vec![upload(&path("d/a.txt"), &l, None)]);
}

#[test]
fn modified_on_drive_downloads_over_the_local_file() {
    let l = local("a.txt", "v1");
    let r = remote_v("a.txt", "v2", 2);
    let plan = plan_ready(vec![l.clone()], vec![r.clone()], b1());
    assert_eq!(plan.actions, vec![download(&a(), &r, Some(&l))]);
    assert_eq!(plan.conflicts, vec![]);
}

#[test]
fn modified_on_drive_without_md5_is_detected_by_version() {
    let l = local("a.txt", "v1");
    let r = remote_with(
        "a.txt",
        "v1",
        R {
            version: 2,
            hashed: false,
            ..R::default()
        },
    );
    assert_eq!(
        plan_ready(vec![l.clone()], vec![r.clone()], b1()).actions,
        vec![download(&a(), &r, Some(&l))]
    );
}

#[test]
fn new_drive_file_downloads_as_a_new_local_file() {
    let r = remote("a.txt", "v1");
    assert_eq!(
        plan_ready(vec![], vec![r.clone()], Some(vec![])).actions,
        vec![download(&a(), &r, None)]
    );
}

#[test]
fn touched_local_file_and_modified_drive_file_downloads() {
    let l = local_at("a.txt", "v1", EDITED_MTIME);
    let r = remote_v("a.txt", "v2", 2);
    assert_eq!(
        plan_ready(vec![l.clone()], vec![r.clone()], b1()).actions,
        vec![download(&a(), &r, Some(&l))]
    );
}

#[test]
fn deleted_locally_unchanged_on_drive_trashes_on_drive() {
    let r = remote("a.txt", "v1");
    let plan = plan_ready(vec![], vec![r.clone()], b1());
    assert_eq!(plan.actions, vec![trash(&a(), &r)]);
    assert_eq!(plan.conflicts, vec![]);
}

#[test]
fn unchanged_locally_deleted_on_drive_recycles_locally() {
    let l = local("a.txt", "v1");
    let plan = plan_ready(vec![l.clone()], vec![], b1());
    assert_eq!(plan.actions, vec![recycle(&a(), &l)]);
    assert_eq!(plan.conflicts, vec![]);
}

#[test]
fn deleted_on_both_sides_only_forgets_the_base() {
    assert_eq!(plan_ready(vec![], vec![], b1()).actions, vec![forget(&a())]);
}

#[test]
fn both_modified_with_different_content_keeps_both_drive_version_becomes_the_copy() {
    let l = local_at("a.txt", "local edit", EDITED_MTIME);
    let r = remote_v("a.txt", "drive edit", 2);
    let copy = conflict_copy("a.txt");
    let plan = plan_ready(vec![l.clone()], vec![r.clone()], b1());
    assert_eq!(
        plan.actions,
        vec![
            move_remote(&copy, &a(), &r, MoveReason::ConflictCopy),
            upload(&a(), &l, None),
            download(&copy, &r.with_path(copy.clone()), None),
        ]
    );
    assert_eq!(
        plan.conflicts,
        vec![conflict(
            &a(),
            ConflictKind::BothModified,
            ConflictResolution::KeptBoth,
            Some(copy)
        )]
    );
}

#[test]
fn same_new_content_on_both_sides_links_without_transfer() {
    let l = local_at("a.txt", "v2", EDITED_MTIME);
    let r = remote_v("a.txt", "v2", 2);
    let plan = plan_ready(vec![l.clone()], vec![r.clone()], b1());
    assert_eq!(plan.actions, vec![link(&a(), &l, &r)]);
    assert_eq!(plan.conflicts, vec![]);
}

#[test]
fn local_hash_unknown_is_treated_as_a_conflict_never_as_a_link() {
    let l = local_unhashed("a.txt", "v2", EDITED_MTIME);
    let r = remote_v("a.txt", "v2", 2);
    let plan = plan_ready(vec![l], vec![r], b1());
    assert_eq!(
        plan.conflicts,
        vec![conflict(
            &a(),
            ConflictKind::BothModified,
            ConflictResolution::KeptBoth,
            Some(conflict_copy("a.txt"))
        )]
    );
}

#[test]
fn modified_locally_deleted_on_drive_keeps_the_local_file_and_reuploads() {
    let l = local_at("a.txt", "v2", EDITED_MTIME);
    let plan = plan_ready(vec![l.clone()], vec![], b1());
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
}

#[test]
fn deleted_locally_modified_on_drive_keeps_the_drive_file_and_redownloads() {
    let r = remote_v("a.txt", "v2", 2);
    let plan = plan_ready(vec![], vec![r.clone()], b1());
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

#[test]
fn both_new_same_name_and_hash_links() {
    let l = local("a.txt", "same");
    let r = remote("a.txt", "same");
    let plan = plan_ready(vec![l.clone()], vec![r.clone()], Some(vec![]));
    assert_eq!(plan.actions, vec![link(&a(), &l, &r)]);
    assert_eq!(plan.conflicts, vec![]);
}

#[test]
fn both_new_same_name_different_hash_keeps_both() {
    let l = local("a.txt", "mine");
    let r = remote("a.txt", "theirs");
    let copy = conflict_copy("a.txt");
    let plan = plan_ready(vec![l.clone()], vec![r.clone()], Some(vec![]));
    assert_eq!(
        plan.actions,
        vec![
            move_remote(&copy, &a(), &r, MoveReason::ConflictCopy),
            upload(&a(), &l, None),
            download(&copy, &r.with_path(copy.clone()), None),
        ]
    );
    assert_eq!(
        plan.conflicts,
        vec![conflict(
            &a(),
            ConflictKind::BothNew,
            ConflictResolution::KeptBoth,
            Some(copy)
        )]
    );
}

#[test]
fn both_new_without_a_local_hash_is_a_conflict() {
    let l = local_unhashed("a.txt", "same", DEFAULT_MTIME);
    let r = remote("a.txt", "same");
    let plan = plan_ready(vec![l], vec![r], Some(vec![]));
    assert_eq!(
        plan.conflicts,
        vec![conflict(
            &a(),
            ConflictKind::BothNew,
            ConflictResolution::KeptBoth,
            Some(conflict_copy("a.txt"))
        )]
    );
}

#[test]
fn several_files_are_planned_independently_in_one_run() {
    let up = local_at("up.txt", "new", EDITED_MTIME);
    let up_r = remote("up.txt", "old");
    let down = local("down.txt", "old");
    let down_r = remote_v("down.txt", "new", 2);
    let plan = plan_ready(
        vec![up.clone(), down.clone()],
        vec![up_r.clone(), down_r.clone()],
        Some(vec![base("up.txt", "old"), base("down.txt", "old")]),
    );
    assert_eq!(
        plan.actions,
        vec![
            upload(&path("up.txt"), &up, Some(&up_r)),
            download(&path("down.txt"), &down_r, Some(&down))
        ]
    );
}

// ---- Change detection (port of ChangeDetectionTest) ----

#[test]
fn local_change_rules() {
    let b = base("a", "v1");
    assert_eq!(local_change(None, None), Change::Absent);
    assert_eq!(local_change(Some(&local("a", "v1")), None), Change::New);
    assert_eq!(local_change(None, Some(&b)), Change::Deleted);
    assert_eq!(
        local_change(Some(&local("a", "v1")), Some(&b)),
        Change::Unchanged
    );
    assert_eq!(
        local_change(Some(&local_unhashed("a", "v1", DEFAULT_MTIME)), Some(&b)),
        Change::Unchanged
    );
    // Same size, same mtime, different bytes: the quick check wins (lazy hashing).
    assert_eq!(
        local_change(Some(&local("a", "v9")), Some(&b)),
        Change::Unchanged
    );
    assert_eq!(
        local_change(Some(&local_at("a", "v1", EDITED_MTIME)), Some(&b)),
        Change::Unchanged
    );
    assert_eq!(
        local_change(Some(&local_at("a", "v1", 1)), Some(&b)),
        Change::Unchanged
    );
    assert_eq!(
        local_change(Some(&local_at("a", "v2", EDITED_MTIME)), Some(&b)),
        Change::Modified
    );
    assert_eq!(
        local_change(Some(&local("a", "longer")), Some(&b)),
        Change::Modified
    );
    assert_eq!(
        local_change(Some(&local_unhashed("a", "v1", EDITED_MTIME)), Some(&b)),
        Change::Modified
    );
}

#[test]
fn remote_change_rules() {
    let b = base("a", "v1");
    assert_eq!(remote_change(None, None), Change::Absent);
    assert_eq!(remote_change(Some(&remote("a", "v1")), None), Change::New);
    assert_eq!(remote_change(None, Some(&b)), Change::Deleted);
    let other = remote_with(
        "a",
        "v1",
        R {
            file_id: Some("other".into()),
            version: 9,
            ..R::default()
        },
    );
    assert_eq!(remote_change(Some(&other), Some(&b)), Change::Unchanged);
    assert_eq!(
        remote_change(Some(&remote("a", "v2")), Some(&b)),
        Change::Modified
    );
    // modifiedTime is never used for change detection.
    let future = remote_with(
        "a",
        "v1",
        R {
            modified_time: i64::MAX,
            ..R::default()
        },
    );
    assert_eq!(remote_change(Some(&future), Some(&b)), Change::Unchanged);
    let past = remote_with(
        "a",
        "v2",
        R {
            modified_time: 0,
            ..R::default()
        },
    );
    assert_eq!(remote_change(Some(&past), Some(&b)), Change::Modified);
    // Without a hash: file id and version.
    let nh = |id: Option<&str>, v: i64| R {
        file_id: id.map(str::to_string),
        version: v,
        hashed: false,
        ..R::default()
    };
    assert_eq!(
        remote_change(Some(&remote_with("a", "v1", nh(None, 1))), Some(&b)),
        Change::Unchanged
    );
    assert_eq!(
        remote_change(Some(&remote_with("a", "v1", nh(None, 2))), Some(&b)),
        Change::Modified
    );
    assert_eq!(
        remote_change(
            Some(&remote_with("a", "v1", nh(Some("new-id"), 1))),
            Some(&b)
        ),
        Change::Modified
    );
    // Base without a hash.
    let no_hash_base = BaseEntry { md5: None, ..b };
    assert_eq!(
        remote_change(Some(&remote("a", "v2")), Some(&no_hash_base)),
        Change::Unchanged
    );
    assert_eq!(
        remote_change(Some(&remote_v("a", "v2", 2)), Some(&no_hash_base)),
        Change::Modified
    );
}

#[test]
fn change_helpers() {
    assert!(Change::New.is_present_change());
    assert!(Change::Modified.is_present_change());
    assert!(!Change::Unchanged.is_present_change());
    assert!(Change::Unchanged.is_quiet());
    assert!(Change::Absent.is_quiet());
    assert!(!Change::Deleted.is_quiet());
    assert!(!Change::Deleted.is_present_change());
}
