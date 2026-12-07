//! The Drive client against the in-memory fake Drive: queries, pagination, retries, tokens, resumable uploads,
//! the pair store, the Drive Sync folders, and full engine runs over HTTP.
use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use drivesync_core::engine::no_progress;
use drivesync_core::plan::{ConflictStamp, StampTime};
use drivesync_core::testing::{FakeLocalStore, InMemoryBaseStore};
use drivesync_core::*;
use drivesync_drive::client::query;
use drivesync_drive::fake::{FAKE_BASE_URL, FakeDrive, Fault};
use drivesync_drive::http::Method;
use drivesync_drive::store::{KEY_PAIR_ID, KEY_ROLE, ROLE_PAIR, ROLE_ROOT, names, unique_name};
use drivesync_drive::*;

struct Rig {
    drive: Arc<FakeDrive>,
    client: Arc<DriveClient>,
}

fn rig_with(auth: Arc<dyn AuthProvider>, chunk: usize) -> Rig {
    let drive = Arc::new(FakeDrive::new());
    let http = Http::new(
        drive.clone(),
        auth,
        BackoffPolicy::immediate(),
        CancelFlag::new(),
    );
    let client =
        Arc::new(DriveClient::with_base_url(Arc::new(http), FAKE_BASE_URL).with_chunk_size(chunk));
    Rig { drive, client }
}

fn rig() -> Rig {
    rig_with(Arc::new(StaticToken("t".into())), 4)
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

fn no_verify() -> impl FnMut() -> StoreResult<bool> {
    || Ok(true)
}

// ---- Client ----

#[test]
fn query_literals_are_escaped() {
    assert_eq!(query::literal("it's a \\ test"), "'it\\'s a \\\\ test'");
    assert_eq!(
        query::child_named(&["a".into(), "b".into()], "x"),
        "('a' in parents or 'b' in parents) and trashed = false and name = 'x'"
    );
}

#[test]
fn list_all_follows_pagination() {
    let r = rig();
    let folder = r.drive.add_folder("root", "F", &[]);
    for i in 0..7 {
        r.drive.add_file(&folder, &format!("f{i}"), "x");
    }
    r.drive.set_page_size(3);
    let files = r.client.list_all(&query::children_of(&[folder])).unwrap();
    assert_eq!(files.len(), 7);
}

#[test]
fn storage_quota_reads_drive_string_numbers_and_unlimited_accounts() {
    let r = rig();
    let id = r.drive.add_file("root", "a.bin", "12345");
    r.drive.add_file("root", "b.bin", "123");
    r.drive.set_trashed(&id, true);
    r.drive.set_quota(Some(1_000), 100);
    let q = r.client.storage_quota().unwrap();
    assert_eq!(
        q,
        StorageQuota {
            usage: 108,
            limit: Some(1_000),
            usage_in_drive_trash: 5,
        }
    );
    assert!((q.fraction_used() - 0.108).abs() < 1e-9);

    r.drive.set_quota(None, 0);
    let unlimited = r.client.storage_quota().unwrap();
    assert_eq!(unlimited.limit, None);
    assert_eq!(unlimited.fraction_used(), 0.0);
}

#[test]
fn get_or_none_maps_404_to_none() {
    let r = rig();
    assert_eq!(r.client.get_or_none("missing").unwrap(), None);
}

#[test]
fn rate_limits_and_server_errors_are_retried_for_reads() {
    let r = rig();
    let id = r.drive.add_file("root", "a", "x");
    r.drive.inject(
        Method::Get,
        &id,
        Fault::Status(429, Some("rateLimitExceeded")),
        2,
    );
    r.drive
        .inject(Method::Get, &id, Fault::Status(503, None), 1);
    r.drive.inject(Method::Get, &id, Fault::Transport, 1);
    assert!(r.client.get_or_none(&id).unwrap().is_some());
}

#[test]
fn a_post_that_lost_its_reply_is_not_resent() {
    let r = rig();
    r.drive
        .inject(Method::Post, "/drive/v3/files", Fault::Transport, 1);
    assert!(r.client.create_folder("F", "root", None).is_err());
    assert_eq!(r.drive.children("root").len(), 0, "never two folders");
}

#[test]
fn rate_limited_posts_are_retried_because_drive_did_not_run_them() {
    let r = rig();
    r.drive.inject(
        Method::Post,
        "/drive/v3/files",
        Fault::Status(403, Some("userRateLimitExceeded")),
        1,
    );
    r.client.create_folder("F", "root", None).unwrap();
    assert_eq!(r.drive.children("root").len(), 1);
}

#[test]
fn errors_are_typed() {
    let r = rig();
    let id = r.drive.add_file("root", "a", "x");
    r.drive.inject(
        Method::Patch,
        &id,
        Fault::Status(403, Some("storageQuotaExceeded")),
        1,
    );
    assert_eq!(
        r.client.trash(&id).unwrap_err().kind,
        StoreErrorKind::QuotaExceeded
    );
    r.drive.inject(
        Method::Patch,
        &id,
        Fault::Status(400, Some("badRequest")),
        1,
    );
    assert_eq!(r.client.trash(&id).unwrap_err().kind, StoreErrorKind::Io);
}

struct CountingAuth {
    calls: AtomicUsize,
    invalidated: Mutex<Vec<String>>,
}

impl AuthProvider for CountingAuth {
    fn access_token(&self) -> StoreResult<String> {
        Ok(format!(
            "token-{}",
            self.calls.fetch_add(1, Ordering::SeqCst)
        ))
    }
    fn invalidate(&self, token: &str) {
        self.invalidated.lock().unwrap().push(token.into());
    }
}

#[test]
fn a_401_refreshes_the_token_once_then_needs_sign_in() {
    let auth = Arc::new(CountingAuth {
        calls: AtomicUsize::new(0),
        invalidated: Mutex::default(),
    });
    let r = rig_with(auth.clone(), 4);
    let id = r.drive.add_file("root", "a", "x");
    r.drive
        .inject(Method::Get, &id, Fault::Status(401, Some("authError")), 1);
    assert!(r.client.get_or_none(&id).unwrap().is_some());
    assert_eq!(*auth.invalidated.lock().unwrap(), vec!["token-0"]);

    r.drive
        .inject(Method::Get, &id, Fault::Status(401, Some("authError")), 2);
    assert_eq!(
        r.client.get_or_none(&id).unwrap_err().kind,
        StoreErrorKind::AuthRequired
    );
}

#[test]
fn resumable_upload_sends_chunks_and_holds_back_the_last_one() {
    let r = rig();
    let mut verified = 0;
    let mut content: &[u8] = b"hello resumable world";
    let mut verify = || {
        verified += 1;
        Ok(true)
    };
    let file = r
        .client
        .upload_new(
            "root",
            "a.txt",
            1_700_000_000_000,
            &mut content,
            &mut verify,
        )
        .unwrap()
        .unwrap();
    assert_eq!(verified, 1);
    assert_eq!(
        r.drive.content(&file.id).as_deref(),
        Some("hello resumable world")
    );
    assert_eq!(
        file.modified_time.as_deref(),
        Some("2023-11-14T22:13:20.000Z")
    );
}

#[test]
fn an_upload_that_fails_verification_creates_nothing_and_closes_the_session() {
    let r = rig();
    let mut content: &[u8] = b"changing file";
    let mut verify = || Ok(false);
    assert_eq!(
        r.client
            .upload_new("root", "a.txt", 0, &mut content, &mut verify)
            .unwrap(),
        None
    );
    assert!(r.drive.children("root").is_empty());
    assert_eq!(r.drive.open_sessions(), 0);
}

#[test]
fn chunk_failures_are_recovered_by_asking_the_session() {
    let r = rig();
    r.drive
        .inject(Method::Put, "upload-session", Fault::Transport, 2);
    r.drive
        .inject(Method::Put, "upload-session", Fault::Status(503, None), 1);
    let mut content: &[u8] = b"0123456789abcdef";
    let file = r
        .client
        .upload_new("root", "a.bin", 0, &mut content, &mut no_verify())
        .unwrap()
        .unwrap();
    assert_eq!(
        r.drive.content(&file.id).as_deref(),
        Some("0123456789abcdef")
    );
}

#[test]
fn replacing_keeps_the_file_id_and_bumps_the_version() {
    let r = rig();
    let id = r.drive.add_file("root", "a.txt", "old");
    let mut content: &[u8] = b"new content";
    let file = r
        .client
        .upload_replace(&id, 0, &mut content, &mut no_verify())
        .unwrap()
        .unwrap();
    assert_eq!(file.id, id);
    assert_eq!(file.version.as_deref(), Some("2"));
    assert_eq!(r.drive.content(&id).as_deref(), Some("new content"));
}

#[test]
fn empty_files_upload_in_one_final_chunk() {
    let r = rig();
    let mut content: &[u8] = b"";
    let file = r
        .client
        .upload_new("root", "empty", 0, &mut content, &mut no_verify())
        .unwrap()
        .unwrap();
    assert_eq!(file.size.as_deref(), Some("0"));
}

// ---- Pair store ----

fn pair(r: &Rig) -> (String, DriveRemoteStore) {
    let folder = r.drive.add_folder("root", "Pair", &[]);
    (
        folder.clone(),
        DriveRemoteStore::new(r.client.clone(), folder),
    )
}

#[test]
fn scan_rebuilds_paths_breadth_first() {
    let r = rig();
    let (root, store) = pair(&r);
    let a = r.drive.add_folder(&root, "A", &[]);
    let b = r.drive.add_folder(&a, "B", &[]);
    r.drive.add_file(&b, "deep.txt", "d");
    r.drive.add_file(&root, "top.txt", "t");
    r.drive.add_google_doc(&a, "Doc");
    let Snapshot::Available(entries) = store.scan().unwrap() else {
        panic!()
    };
    let paths: HashSet<String> = entries.iter().map(|e| e.path.to_string()).collect();
    assert_eq!(
        paths,
        ["A", "A/B", "A/B/deep.txt", "top.txt", "A/Doc"]
            .iter()
            .map(|s| s.to_string())
            .collect()
    );
    let doc = entries.iter().find(|e| e.path.as_str() == "A/Doc").unwrap();
    assert!(doc.is_google_native());
}

#[test]
fn a_missing_or_trashed_pair_folder_is_unavailable_not_empty() {
    let r = rig();
    let (root, store) = pair(&r);
    r.drive.set_trashed(&root, true);
    assert!(matches!(store.scan().unwrap(), Snapshot::Unavailable(_)));
    r.drive.delete_forever(&root);
    assert!(matches!(store.scan().unwrap(), Snapshot::Unavailable(_)));
}

#[test]
fn stat_follows_renames_and_drops_files_that_left_the_pair() {
    let r = rig();
    let (root, store) = pair(&r);
    let a = r.drive.add_folder(&root, "A", &[]);
    let f = r.drive.add_file(&a, "x.txt", "x");
    assert_eq!(
        store.stat(&f).unwrap().unwrap().path,
        RelPath::of("A/x.txt")
    );
    r.drive.rename(&a, "Renamed");
    assert_eq!(
        store.stat(&f).unwrap().unwrap().path,
        RelPath::of("Renamed/x.txt")
    );
    r.drive.set_trashed(&a, true);
    assert_eq!(store.stat(&f).unwrap(), None, "under a trashed folder");
}

#[test]
fn drive_names_that_cannot_be_path_segments_are_mapped() {
    assert_eq!(names::to_segment("a/b"), "a_b");
    assert_eq!(names::to_segment("."), "_.");
    assert_eq!(names::to_segment(".."), "_..");
    assert_eq!(names::to_segment(""), "_");
    let r = rig();
    let (root, store) = pair(&r);
    r.drive.add_file(&root, "a/b", "x");
    assert_eq!(store.lookup(&RelPath::of("a_b")).unwrap().len(), 1);
}

#[test]
fn moves_rename_and_reparent() {
    let r = rig();
    let (root, store) = pair(&r);
    let a = r.drive.add_folder(&root, "A", &[]);
    let f = r.drive.add_file(&root, "x.txt", "x");
    let moved = store.move_to(&f, &RelPath::of("A/y.txt")).unwrap();
    assert_eq!(moved.path, RelPath::of("A/y.txt"));
    assert_eq!(r.drive.file(&f).unwrap().parents, vec![a]);
    assert_eq!(r.drive.file(&f).unwrap().name, "y.txt");
}

// ---- Drive Sync folders ----

#[test]
fn root_is_found_by_tag_and_the_oldest_wins() {
    let r = rig();
    let folders = DriveSyncFolders::new(r.client.clone());
    r.drive.add_folder("root", "Drive Sync", &[]); // A user folder with the same name does not count.
    let first = folders.find_or_create_root().unwrap();
    assert_eq!(
        r.drive
            .file(&first)
            .unwrap()
            .app_properties
            .get(KEY_ROLE)
            .map(String::as_str),
        Some(ROLE_ROOT)
    );
    assert_eq!(
        folders.find_or_create_root().unwrap(),
        first,
        "found, not duplicated"
    );
    r.drive
        .add_folder("root", "Drive Sync", &[(KEY_ROLE, ROLE_ROOT)]); // Another device raced: younger.
    assert_eq!(folders.find_or_create_root().unwrap(), first);
    r.drive.rename(&first, "Renamed by the user");
    assert_eq!(folders.find_root().unwrap().unwrap().id, first);
}

#[test]
fn pair_folders_get_tags_and_unique_names() {
    let r = rig();
    let folders = DriveSyncFolders::new(r.client.clone());
    let root = folders.find_or_create_root().unwrap();
    let a = folders
        .create_pair_folder(&root, "Notes", "uuid-1", None)
        .unwrap();
    let b = folders
        .create_pair_folder(&root, "Notes", "uuid-2", None)
        .unwrap();
    let blank = folders
        .create_pair_folder(&root, "  ", "uuid-3", None)
        .unwrap();
    assert_eq!(
        (a.name.as_str(), b.name.as_str(), blank.name.as_str()),
        ("Notes", "Notes (2)", "Folder")
    );
    let file = r.drive.file(&b.folder_id).unwrap();
    assert_eq!(
        file.app_properties.get(KEY_ROLE).map(String::as_str),
        Some(ROLE_PAIR)
    );
    assert_eq!(
        file.app_properties.get(KEY_PAIR_ID).map(String::as_str),
        Some("uuid-2")
    );
    r.drive.add_folder(&root, "Untagged", &[]);
    let listed: Vec<String> = folders
        .pair_folders(&root)
        .unwrap()
        .into_iter()
        .map(|p| p.name)
        .collect();
    assert_eq!(listed, vec!["Folder", "Notes", "Notes (2)"]);
    assert_eq!(folders.status(&a.folder_id).unwrap(), FolderStatus::Ok);
    folders.trash_folder(&a.folder_id).unwrap();
    assert_eq!(folders.status(&a.folder_id).unwrap(), FolderStatus::Trashed);
    assert_eq!(folders.status("nope").unwrap(), FolderStatus::Missing);
    assert_eq!(
        unique_name("x", &HashSet::from(["x".into(), "x (2)".into()])),
        "x (3)"
    );
}

// ---- The engine over HTTP ----

struct Device {
    local: Arc<FakeLocalStore>,
    engine: SyncEngine,
}

fn device(client: &Arc<DriveClient>, folder: &str, start: i64) -> Device {
    let local = Arc::new(FakeLocalStore::new(start));
    let remote = Arc::new(DriveRemoteStore::new(client.clone(), folder));
    let engine = SyncEngine::new(
        local.clone(),
        remote,
        Arc::new(InMemoryBaseStore::default()),
    );
    Device { local, engine }
}

impl Device {
    fn sync(&self) -> (drivesync_core::plan::SyncPlan, ExecutionReport) {
        match self
            .engine
            .sync(
                PairSettings::default(),
                stamp(),
                RunOptions::default(),
                &no_progress,
            )
            .unwrap()
        {
            SyncOutcome::Completed { plan, report } => {
                assert!(report.all_done(), "{:?}", report.results);
                (plan, report)
            }
            other => panic!("{other:?}"),
        }
    }
}

#[test]
fn two_devices_converge_through_the_http_client() {
    let r = rig();
    let folder = r.drive.add_folder("root", "Pair", &[]);
    let a = device(&r.client, &folder, 1_000_000);
    let b = device(&r.client, &folder, 5_000_000);
    a.local.write("notes/todo.md", "1");
    a.local
        .write("big.bin", "a file bigger than one four-byte chunk");
    a.sync();
    b.sync();
    assert_eq!(a.local.files(), b.local.files());

    // Rename on A → a Drive move (no re-upload) → a local move on B.
    a.local.rename("notes/todo.md", "notes/done.md");
    r.drive.clear_requests();
    a.sync();
    assert!(
        !r.drive.requests().iter().any(|(_, u)| u.contains("upload")),
        "a rename is not an upload"
    );
    b.sync();
    assert_eq!(b.local.content("notes/done.md").as_deref(), Some("1"));
    assert!(!b.local.exists("notes/todo.md"));

    // Delete on B → Drive trash → A's recycle folder.
    b.local.delete("big.bin");
    b.sync();
    a.sync();
    assert!(a.local.recycled().contains_key("big.bin"));

    // Both edit → keep both everywhere.
    a.local.write("notes/done.md", "from A");
    b.local.write("notes/done.md", "from B");
    a.sync();
    b.sync();
    a.sync();
    assert_eq!(a.local.files(), b.local.files());
    assert_eq!(a.local.files().len(), 2);

    // Converged: nothing left to do on either side.
    assert!(a.sync().0.actions.is_empty());
    assert!(b.sync().0.actions.is_empty());
}

#[test]
fn a_file_added_on_the_drive_website_syncs_down() {
    let r = rig();
    let folder = r.drive.add_folder("root", "Pair", &[]);
    let d = device(&r.client, &folder, 1_000_000);
    d.local.write("a.txt", "A");
    d.sync();
    r.drive.add_file(&folder, "web.txt", "from the web");
    d.sync();
    assert_eq!(d.local.content("web.txt").as_deref(), Some("from the web"));
    assert!(d.sync().0.actions.is_empty());
}
