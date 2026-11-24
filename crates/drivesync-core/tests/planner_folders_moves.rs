//! Folders (existence only) and rename/move detection. Port of `SyncPlannerFolderTest` and `SyncPlannerMoveTest`.
mod common;
use common::*;

fn d() -> RelPath {
    path("d")
}
fn ld() -> LocalEntry {
    local_folder("d")
}
fn rd() -> RemoteEntry {
    remote_folder("d")
}
fn bd() -> BaseEntry {
    base_folder("d")
}

// ---- Folder creation ----

#[test]
fn folder_creation() {
    assert_eq!(
        plan_ready(vec![ld()], vec![], Some(vec![])).actions,
        vec![create_remote_folder(&d())]
    );
    assert_eq!(
        plan_ready(vec![], vec![rd()], Some(vec![])).actions,
        vec![create_local_folder(&d())]
    );
    assert_eq!(
        plan_ready(vec![ld()], vec![rd()], None).actions,
        vec![link(&d(), &ld(), &rd())]
    );
    assert_nothing_to_do(&plan_ready(vec![ld()], vec![rd()], Some(vec![bd()])));
}

#[test]
fn nested_new_folders_are_created_parents_first() {
    let plan = plan_ready(
        vec![
            local_folder("a/b/c"),
            local_folder("a"),
            local_folder("a/b"),
        ],
        vec![],
        None,
    );
    assert_eq!(
        plan.actions,
        vec![
            create_remote_folder(&path("a")),
            create_remote_folder(&path("a/b")),
            create_remote_folder(&path("a/b/c"))
        ]
    );
}

#[test]
fn new_folder_with_a_file_creates_the_folder_before_the_upload() {
    let x = local("d/x.txt", "x");
    let plan = plan_ready(vec![ld(), x.clone()], vec![], Some(vec![]));
    assert_eq!(
        plan.actions,
        vec![create_remote_folder(&d()), upload(&x.path, &x, None)]
    );
}

// ---- Deleted on the phone/computer ----

#[test]
fn empty_folder_deleted_locally_is_trashed_on_drive() {
    assert_eq!(
        plan_ready(vec![], vec![rd()], Some(vec![bd()])).actions,
        vec![trash(&d(), &rd())]
    );
}

#[test]
fn folder_and_its_files_are_trashed_deepest_first() {
    let x = synced("d/x.txt", "x");
    let e = synced("d/e/y.txt", "y");
    let re = remote_folder("d/e");
    let plan = plan_ready(
        vec![],
        vec![rd(), re.clone(), x.remote.clone(), e.remote.clone()],
        Some(vec![bd(), base_folder("d/e"), x.base, e.base]),
    );
    assert_eq!(
        plan.actions,
        vec![
            trash(&e.remote.path, &e.remote),
            trash(&path("d/e"), &re),
            trash(&x.remote.path, &x.remote),
            trash(&d(), &rd())
        ]
    );
}

#[test]
fn a_new_drive_file_inside_keeps_the_folder_and_comes_down() {
    let fresh = remote("d/new.txt", "n");
    let plan = plan_ready(vec![], vec![rd(), fresh.clone()], Some(vec![bd()]));
    assert_eq!(
        plan.actions,
        vec![
            create_local_folder(&d()),
            download(&fresh.path, &fresh, None)
        ]
    );
}

#[test]
fn an_edited_drive_file_inside_keeps_the_folder() {
    let edited = remote_v("d/x.txt", "v2", 2);
    let plan = plan_ready(
        vec![],
        vec![rd(), edited.clone()],
        Some(vec![bd(), base("d/x.txt", "v1")]),
    );
    assert_eq!(
        plan.actions,
        vec![
            create_local_folder(&d()),
            download(&edited.path, &edited, None)
        ]
    );
    assert_eq!(
        plan.conflicts,
        vec![conflict(
            &edited.path,
            ConflictKind::LocalDeletedRemoteModified,
            ConflictResolution::KeptModified,
            None
        )]
    );
}

#[test]
fn a_google_doc_inside_keeps_the_drive_folder() {
    let doc = google_native("d/Notes");
    let plan = plan_ready(vec![], vec![rd(), doc.clone()], Some(vec![bd()]));
    assert_eq!(plan.actions, vec![create_local_folder(&d())]);
    assert_eq!(
        plan.skipped,
        vec![skipped(&doc.path, SkipReason::GoogleNative)]
    );
}

#[test]
fn an_ignored_drive_file_inside_keeps_the_drive_folder() {
    let plan = plan_ready(vec![], vec![rd(), remote("d/x.tmp", "t")], Some(vec![bd()]));
    assert_eq!(plan.actions, vec![create_local_folder(&d())]);
}

// ---- Deleted on Drive ----

#[test]
fn empty_folder_deleted_on_drive_is_recycled_locally() {
    assert_eq!(
        plan_ready(vec![ld()], vec![], Some(vec![bd()])).actions,
        vec![recycle(&d(), &ld())]
    );
}

#[test]
fn folder_and_its_unchanged_files_are_recycled_deepest_first() {
    let x = synced("d/x.txt", "x");
    let plan = plan_ready(
        vec![ld(), x.local.clone()],
        vec![],
        Some(vec![bd(), x.base]),
    );
    assert_eq!(
        plan.actions,
        vec![recycle(&x.local.path, &x.local), recycle(&d(), &ld())]
    );
}

#[test]
fn a_new_local_file_or_subfolder_inside_keeps_the_folder() {
    let fresh = local("d/new.txt", "n");
    let plan = plan_ready(vec![ld(), fresh.clone()], vec![], Some(vec![bd()]));
    assert_eq!(
        plan.actions,
        vec![
            create_remote_folder(&d()),
            upload(&fresh.path, &fresh, None)
        ]
    );

    let sub = local_folder("d/sub");
    let plan = plan_ready(vec![ld(), sub.clone()], vec![], Some(vec![bd()]));
    assert_eq!(
        plan.actions,
        vec![create_remote_folder(&d()), create_remote_folder(&sub.path)]
    );
}

#[test]
fn an_edited_local_file_inside_keeps_the_folder() {
    let edited = local_at("d/x.txt", "v2", EDITED_MTIME);
    let plan = plan_ready(
        vec![ld(), edited.clone()],
        vec![],
        Some(vec![bd(), base("d/x.txt", "v1")]),
    );
    assert_eq!(
        plan.actions,
        vec![
            create_remote_folder(&d()),
            upload(&edited.path, &edited, None)
        ]
    );
}

#[test]
fn an_ignored_local_file_inside_keeps_the_local_folder() {
    let partial = local("d/.x.jpg.drivesync-part", "half");
    assert_eq!(
        plan_ready(vec![ld(), partial], vec![], Some(vec![bd()])).actions,
        vec![create_remote_folder(&d())]
    );
}

#[test]
fn folder_deleted_on_both_sides_is_forgotten() {
    assert_eq!(
        plan_ready(vec![], vec![], Some(vec![bd()])).actions,
        vec![forget(&d())]
    );
}

#[test]
fn upload_only_folders() {
    let up = settings(SyncDirection::UploadOnly, false);
    let mirror = settings(SyncDirection::UploadOnly, true);
    assert_nothing_to_do(&plan_ready_s(vec![], vec![rd()], Some(vec![]), up));
    assert_eq!(
        plan_ready_s(vec![ld()], vec![], Some(vec![bd()]), up).actions,
        vec![create_remote_folder(&d())]
    );
    assert_eq!(
        plan_ready_s(vec![], vec![rd()], Some(vec![bd()]), up).actions,
        vec![forget(&d())]
    );
    assert_eq!(
        plan_ready_s(vec![], vec![rd()], Some(vec![bd()]), mirror).actions,
        vec![trash(&d(), &rd())]
    );
    let drive_only = remote("d/drive-only.txt", "x");
    assert_eq!(
        plan_ready_s(vec![], vec![rd(), drive_only], Some(vec![bd()]), mirror).actions,
        vec![forget(&d())]
    );
}

#[test]
fn download_only_folders() {
    let down = settings(SyncDirection::DownloadOnly, false);
    let mirror = settings(SyncDirection::DownloadOnly, true);
    assert_nothing_to_do(&plan_ready_s(vec![ld()], vec![], Some(vec![]), down));
    assert_eq!(
        plan_ready_s(vec![], vec![rd()], Some(vec![bd()]), down).actions,
        vec![create_local_folder(&d())]
    );
    assert_eq!(
        plan_ready_s(vec![ld()], vec![], Some(vec![bd()]), down).actions,
        vec![forget(&d())]
    );
    assert_eq!(
        plan_ready_s(vec![ld()], vec![], Some(vec![bd()]), mirror).actions,
        vec![recycle(&d(), &ld())]
    );
    let phone_only = local("d/phone-only.txt", "x");
    assert_eq!(
        plan_ready_s(vec![ld(), phone_only], vec![], Some(vec![bd()]), mirror).actions,
        vec![forget(&d())]
    );
}

// ---- Local moves ----

fn old() -> RelPath {
    path("old.txt")
}
fn new() -> RelPath {
    path("new.txt")
}
fn old_base() -> BaseEntry {
    base("old.txt", "content")
}
fn r() -> RemoteEntry {
    remote("old.txt", "content")
}
fn moved() -> LocalEntry {
    local_at("new.txt", "content", EDITED_MTIME)
}

#[test]
fn renamed_locally_renames_the_drive_file() {
    let plan = plan_ready(vec![moved()], vec![r()], Some(vec![old_base()]));
    assert_eq!(
        plan.actions,
        vec![move_remote(&new(), &old(), &r(), MoveReason::DetectedMove)]
    );
    assert_eq!(plan.conflicts, vec![]);
    let plan = plan_ready_s(
        vec![moved()],
        vec![r()],
        Some(vec![old_base()]),
        settings(SyncDirection::UploadOnly, false),
    );
    assert_eq!(
        plan.actions,
        vec![move_remote(&new(), &old(), &r(), MoveReason::DetectedMove)]
    );
}

#[test]
fn download_only_pairs_ignore_local_moves_and_restore_the_file() {
    let plan = plan_ready_s(
        vec![moved()],
        vec![r()],
        Some(vec![old_base()]),
        settings(SyncDirection::DownloadOnly, false),
    );
    assert_eq!(plan.actions, vec![download(&old(), &r(), None)]);
}

#[test]
fn move_into_a_new_subfolder_creates_the_drive_folder_first() {
    let into = local("sub/old.txt", "content");
    let plan = plan_ready(
        vec![local_folder("sub"), into],
        vec![r()],
        Some(vec![old_base()]),
    );
    assert_eq!(
        plan.actions,
        vec![
            create_remote_folder(&path("sub")),
            move_remote(&path("sub/old.txt"), &old(), &r(), MoveReason::DetectedMove)
        ]
    );
}

#[test]
fn unmatched_local_moves_fall_back_to_upload_and_trash() {
    let unhashed = local_unhashed("new.txt", "content", DEFAULT_MTIME);
    let plan = plan_ready(vec![unhashed.clone()], vec![r()], Some(vec![old_base()]));
    assert_eq!(
        plan.actions,
        vec![upload(&new(), &unhashed, None), trash(&old(), &r())]
    );

    let other = local("new.txt", "CONTENT");
    let plan = plan_ready(vec![other.clone()], vec![r()], Some(vec![old_base()]));
    assert_eq!(
        plan.actions,
        vec![upload(&new(), &other, None), trash(&old(), &r())]
    );
}

#[test]
fn ambiguous_local_moves_are_not_matched() {
    let twin = local("twin.txt", "content");
    let plan = plan_ready(
        vec![moved(), twin.clone()],
        vec![r()],
        Some(vec![old_base()]),
    );
    assert_eq!(
        plan.actions,
        vec![
            upload(&new(), &moved(), None),
            upload(&path("twin.txt"), &twin, None),
            trash(&old(), &r())
        ]
    );

    let r2 = remote("old2.txt", "content");
    let plan = plan_ready(
        vec![moved()],
        vec![r(), r2.clone()],
        Some(vec![old_base(), base("old2.txt", "content")]),
    );
    assert_eq!(
        plan.actions,
        vec![
            upload(&new(), &moved(), None),
            trash(&old(), &r()),
            trash(&path("old2.txt"), &r2)
        ]
    );
}

#[test]
fn a_drive_edit_to_the_old_file_blocks_the_move() {
    let edited = remote_with(
        "old.txt",
        "content",
        R {
            version: 2,
            hashed: false,
            ..R::default()
        },
    );
    let plan = plan_ready(vec![moved()], vec![edited.clone()], Some(vec![old_base()]));
    assert_eq!(
        plan.actions,
        vec![
            upload(&new(), &moved(), None),
            download(&old(), &edited, None)
        ]
    );
    assert_eq!(
        plan.conflicts,
        vec![conflict(
            &old(),
            ConflictKind::LocalDeletedRemoteModified,
            ConflictResolution::KeptModified,
            None
        )]
    );
}

#[test]
fn a_target_that_already_exists_on_drive_is_not_a_move_target() {
    let there = remote("new.txt", "content");
    let plan = plan_ready(
        vec![moved()],
        vec![r(), there.clone()],
        Some(vec![old_base()]),
    );
    assert_eq!(
        plan.actions,
        vec![link(&new(), &moved(), &there), trash(&old(), &r())]
    );
}

#[test]
fn several_independent_moves_in_one_run() {
    let r2 = remote("b.txt", "bee");
    let moved2 = local("dir/b.txt", "bee");
    let plan = plan_ready(
        vec![moved(), moved2, local_folder("dir")],
        vec![r(), r2],
        Some(vec![old_base(), base("b.txt", "bee")]),
    );
    assert_eq!(
        plan.summary(),
        vec![
            "CreateRemoteFolder:dir",
            "MoveRemote:dir/b.txt",
            "MoveRemote:new.txt"
        ]
    );
}

// ---- Drive moves ----

fn l() -> LocalEntry {
    local("old.txt", "content")
}
fn moved_r() -> RemoteEntry {
    remote_with(
        "new.txt",
        "content",
        R {
            file_id: Some("id:old.txt".into()),
            version: 2,
            ..R::default()
        },
    )
}

#[test]
fn renamed_on_drive_renames_the_local_file() {
    let plan = plan_ready(vec![l()], vec![moved_r()], Some(vec![old_base()]));
    assert_eq!(
        plan.actions,
        vec![move_local(
            &new(),
            &old(),
            &l(),
            MoveReason::DetectedMove,
            Some(&moved_r())
        )]
    );
    assert_eq!(plan.conflicts, vec![]);
    let plan = plan_ready_s(
        vec![l()],
        vec![moved_r()],
        Some(vec![old_base()]),
        settings(SyncDirection::DownloadOnly, false),
    );
    assert_eq!(
        plan.actions,
        vec![move_local(
            &new(),
            &old(),
            &l(),
            MoveReason::DetectedMove,
            Some(&moved_r())
        )]
    );
}

#[test]
fn upload_only_pairs_ignore_drive_moves_and_restore_the_backup() {
    let plan = plan_ready_s(
        vec![l()],
        vec![moved_r()],
        Some(vec![old_base()]),
        settings(SyncDirection::UploadOnly, false),
    );
    assert_eq!(plan.actions, vec![upload(&old(), &l(), None)]);
}

#[test]
fn move_into_a_new_drive_folder_creates_the_local_folder_first() {
    let deeper = moved_r().with_path(path("sub/old.txt"));
    let plan = plan_ready(
        vec![l()],
        vec![remote_folder("sub"), deeper.clone()],
        Some(vec![old_base()]),
    );
    assert_eq!(
        plan.actions,
        vec![
            create_local_folder(&path("sub")),
            move_local(
                &path("sub/old.txt"),
                &old(),
                &l(),
                MoveReason::DetectedMove,
                Some(&deeper)
            ),
        ]
    );
}

#[test]
fn a_local_edit_blocks_the_drive_move_and_both_versions_survive() {
    let edited = local_at("old.txt", "phone edit", EDITED_MTIME);
    let plan = plan_ready(
        vec![edited.clone()],
        vec![moved_r()],
        Some(vec![old_base()]),
    );
    assert_eq!(
        plan.actions,
        vec![
            upload(&old(), &edited, None),
            download(&new(), &moved_r(), None)
        ]
    );
    assert_eq!(
        plan.conflicts,
        vec![conflict(
            &old(),
            ConflictKind::LocalModifiedRemoteDeleted,
            ConflictResolution::KeptModified,
            None
        )]
    );
}

#[test]
fn a_drive_content_change_blocks_the_move() {
    let changed = remote_with(
        "new.txt",
        "changed",
        R {
            file_id: Some("id:old.txt".into()),
            version: 3,
            ..R::default()
        },
    );
    let plan = plan_ready(vec![l()], vec![changed.clone()], Some(vec![old_base()]));
    assert_eq!(
        plan.actions,
        vec![download(&new(), &changed, None), recycle(&old(), &l())]
    );
}

#[test]
fn a_target_that_already_exists_locally_blocks_the_move() {
    let blocker = local("new.txt", "other");
    let plan = plan_ready(vec![l(), blocker], vec![moved_r()], Some(vec![old_base()]));
    let kinds: Vec<&str> = plan.actions.iter().map(|a| a.kind()).collect();
    assert_eq!(
        kinds,
        vec!["MoveRemote", "Upload", "Download", "RecycleLocal"]
    );
}

#[test]
fn drive_folder_rename_moves_each_file_and_replaces_the_folder() {
    let x = local("A/x.txt", "x");
    let moved_x = remote_with(
        "B/x.txt",
        "x",
        R {
            file_id: Some("id:A/x.txt".into()),
            ..R::default()
        },
    );
    let plan = plan_ready(
        vec![local_folder("A"), x.clone()],
        vec![remote_folder_id("B", "id:A"), moved_x.clone()],
        Some(vec![base_folder("A"), base("A/x.txt", "x")]),
    );
    assert_eq!(
        plan.actions,
        vec![
            create_local_folder(&path("B")),
            move_local(
                &path("B/x.txt"),
                &path("A/x.txt"),
                &x,
                MoveReason::DetectedMove,
                Some(&moved_x)
            ),
            recycle(&path("A"), &local_folder("A")),
        ]
    );
}

#[test]
fn local_folder_rename_moves_each_drive_file_and_replaces_the_folder() {
    let ra = remote_folder("A");
    let plan = plan_ready(
        vec![local_folder("B"), local("B/x.txt", "x")],
        vec![ra.clone(), remote("A/x.txt", "x")],
        Some(vec![base_folder("A"), base("A/x.txt", "x")]),
    );
    assert_eq!(
        plan.actions,
        vec![
            create_remote_folder(&path("B")),
            move_remote(
                &path("B/x.txt"),
                &path("A/x.txt"),
                &remote("A/x.txt", "x"),
                MoveReason::DetectedMove
            ),
            trash(&path("A"), &ra),
        ]
    );
}

#[test]
fn base_entry_of_a_move_is_never_forgotten_separately() {
    let plan = plan_ready(
        vec![local("new.txt", "content")],
        vec![remote("old.txt", "content")],
        Some(vec![old_base()]),
    );
    assert_eq!(
        plan.actions
            .iter()
            .filter(|a| matches!(a, SyncAction::ForgetBase { .. }))
            .count(),
        0
    );
}
