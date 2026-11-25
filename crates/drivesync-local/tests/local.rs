//! `FsLocalStore` on real temporary folders: the `LocalStore` contract, safety cases, engine runs against the
//! fake Drive, and the watcher.
use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::time::Duration;

use drivesync_core::engine::no_progress;
use drivesync_core::plan::{ConflictStamp, StampTime};
use drivesync_core::testing::{FakeRemoteStore, InMemoryBaseStore, md5_hex};
use drivesync_core::*;
use drivesync_local::*;
use tempfile::TempDir;

fn p(s: &str) -> RelPath {
    RelPath::of(s)
}

fn store(dir: &TempDir) -> FsLocalStore {
    FsLocalStore::new(dir.path(), volume_id(dir.path()), CancelFlag::new())
}

fn write(dir: &TempDir, rel: &str, content: &str) {
    let path = dir.path().join(rel);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn read(dir: &TempDir, rel: &str) -> Option<String> {
    fs::read_to_string(dir.path().join(rel)).ok()
}

fn entries(s: &FsLocalStore) -> Vec<LocalEntry> {
    match s.scan().unwrap() {
        Snapshot::Available(mut e) => {
            e.sort_by(|a, b| a.path.cmp(&b.path));
            e
        }
        Snapshot::Unavailable(r) => panic!("unavailable: {r}"),
    }
}

#[test]
fn scan_lists_files_and_folders_with_sizes_and_mtimes() {
    let dir = TempDir::new().unwrap();
    write(&dir, "a.txt", "hello");
    write(&dir, "sub/b.txt", "bee");
    fs::create_dir(dir.path().join("empty")).unwrap();
    let e = entries(&store(&dir));
    let summary: Vec<(String, bool, i64)> = e
        .iter()
        .map(|e| (e.path.to_string(), e.is_folder, e.size))
        .collect();
    assert_eq!(
        summary,
        vec![
            ("a.txt".into(), false, 5),
            ("empty".into(), true, 0),
            ("sub".into(), true, 0),
            ("sub/b.txt".into(), false, 3)
        ]
    );
    assert!(e[0].last_modified > 0);
    assert_eq!(e[0].md5, None, "hashing is lazy");
}

#[test]
fn scan_skips_symlinks_special_files_and_desktop_junk() {
    let dir = TempDir::new().unwrap();
    write(&dir, "real.txt", "x");
    write(&dir, ".DS_Store", "junk");
    write(&dir, ".~lock.report.odt#", "lock");
    write(&dir, "sub/.goutputstream-ABC", "partial");
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(dir.path().join("real.txt"), dir.path().join("link.txt"))
            .unwrap();
        std::os::unix::fs::symlink("/etc", dir.path().join("etc-link")).unwrap();
    }
    let names: Vec<String> = entries(&store(&dir))
        .iter()
        .map(|e| e.path.to_string())
        .collect();
    assert_eq!(names, vec!["real.txt", "sub"]);
}

#[test]
fn a_missing_root_or_another_volume_is_unavailable_not_empty() {
    let dir = TempDir::new().unwrap();
    let gone = dir.path().join("gone");
    let s = FsLocalStore::new(&gone, None, CancelFlag::new());
    assert!(matches!(s.scan().unwrap(), Snapshot::Unavailable(_)));

    write(&dir, "file", "x");
    let s = FsLocalStore::new(dir.path().join("file"), None, CancelFlag::new());
    assert!(
        matches!(s.scan().unwrap(), Snapshot::Unavailable(_)),
        "a file, not a folder"
    );

    let s = FsLocalStore::new(
        dir.path(),
        volume_id(dir.path()).map(|v| v + 1),
        CancelFlag::new(),
    );
    match s.scan().unwrap() {
        Snapshot::Unavailable(reason) => assert!(reason.contains("not connected"), "{reason}"),
        other => panic!("{other:?}"),
    }
}

#[cfg(unix)]
#[test]
fn an_unreadable_subfolder_pauses_instead_of_looking_deleted() {
    use std::os::unix::fs::PermissionsExt;
    if unsafe_is_root() {
        return; // root can read anything
    }
    let dir = TempDir::new().unwrap();
    write(&dir, "locked/a.txt", "x");
    fs::set_permissions(dir.path().join("locked"), fs::Permissions::from_mode(0o000)).unwrap();
    let result = store(&dir).scan().unwrap();
    fs::set_permissions(dir.path().join("locked"), fs::Permissions::from_mode(0o755)).unwrap();
    assert!(matches!(result, Snapshot::Unavailable(_)), "{result:?}");
}

#[cfg(unix)]
fn unsafe_is_root() -> bool {
    std::env::var("USER").map(|u| u == "root").unwrap_or(false)
}

#[test]
fn stat_md5_and_read() {
    let dir = TempDir::new().unwrap();
    write(&dir, "a.txt", "hello");
    let s = store(&dir);
    assert_eq!(s.stat(&p("a.txt")).unwrap().unwrap().size, 5);
    assert_eq!(s.stat(&p("missing")).unwrap(), None);
    assert_eq!(s.md5(&p("a.txt")).unwrap(), md5_hex(b"hello"));
    let mut text = String::new();
    std::io::Read::read_to_string(&mut s.open(&p("a.txt")).unwrap(), &mut text).unwrap();
    assert_eq!(text, "hello");
}

#[test]
fn downloads_go_temp_then_rename_and_can_recycle_the_old_file() {
    let dir = TempDir::new().unwrap();
    write(&dir, "a.txt", "old");
    let s = store(&dir);
    let temp = drivesync_core::plan::temp_path_for(&p("a.txt"));
    let written = s
        .write_temp(&temp, &mut |w| Ok(w.write_all(b"new content")?))
        .unwrap();
    assert_eq!(written.size, 11);
    assert_eq!(
        read(&dir, "a.txt").as_deref(),
        Some("old"),
        "target untouched until commit"
    );
    s.commit_temp(&temp, &p("a.txt"), true).unwrap();
    assert_eq!(read(&dir, "a.txt").as_deref(), Some("new content"));
    assert_eq!(
        read(&dir, ".drivesync-recycle/a.txt").as_deref(),
        Some("old")
    );
    assert!(!dir.path().join(".a.txt.drivesync-part").exists());
}

#[test]
fn delete_temp_refuses_anything_but_temp_files() {
    let dir = TempDir::new().unwrap();
    write(&dir, "precious.txt", "x");
    let s = store(&dir);
    assert!(s.delete_temp(&p("precious.txt")).is_err());
    assert!(dir.path().join("precious.txt").exists());
    s.delete_temp(&p(".gone.drivesync-part")).unwrap();
}

#[test]
fn folders_moves_and_recycle() {
    let dir = TempDir::new().unwrap();
    let s = store(&dir);
    s.create_folder(&p("d")).unwrap();
    s.create_folder(&p("d")).unwrap(); // idempotent
    assert!(s.create_folder(&p("x/y")).is_err(), "parent must exist");
    write(&dir, "d/a.txt", "a");
    write(&dir, "b.txt", "b");
    assert!(
        s.move_to(&p("d/a.txt"), &p("b.txt")).is_err(),
        "never overwrites"
    );
    s.move_to(&p("d/a.txt"), &p("d/renamed.txt")).unwrap();
    assert_eq!(read(&dir, "d/renamed.txt").as_deref(), Some("a"));
    s.recycle(&p("b.txt")).unwrap();
    write(&dir, "b.txt", "b2");
    s.recycle(&p("b.txt")).unwrap();
    assert_eq!(read(&dir, ".drivesync-recycle/b.txt").as_deref(), Some("b"));
    assert_eq!(
        read(&dir, ".drivesync-recycle/b.txt (2)").as_deref(),
        Some("b2")
    );
    s.recycle(&p("d")).unwrap();
    assert_eq!(
        read(&dir, ".drivesync-recycle/d/renamed.txt").as_deref(),
        Some("a")
    );
}

// ---- The engine on a real folder ----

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

fn run(engine: &SyncEngine) -> (drivesync_core::plan::SyncPlan, ExecutionReport) {
    match engine
        .sync(
            PairSettings::default(),
            stamp(),
            RunOptions::default(),
            &no_progress,
        )
        .unwrap()
    {
        SyncOutcome::Completed { plan, report } => (plan, report),
        other => panic!("{other:?}"),
    }
}

#[test]
fn engine_syncs_a_real_folder_both_ways_and_converges() {
    let dir = TempDir::new().unwrap();
    write(&dir, "notes/a.md", "local A");
    write(&dir, "photo.jpg", "jpeg bytes");
    let remote = Arc::new(FakeRemoteStore::default());
    remote.write("drive.txt", "from drive");
    remote.write("Docs/b.pdf", "pdf");
    let engine = SyncEngine::new(
        Arc::new(store(&dir)),
        remote.clone(),
        Arc::new(InMemoryBaseStore::default()),
    );
    let (_, report) = run(&engine);
    assert!(report.all_done(), "{:?}", report.results);
    assert_eq!(read(&dir, "drive.txt").as_deref(), Some("from drive"));
    assert_eq!(read(&dir, "Docs/b.pdf").as_deref(), Some("pdf"));
    assert_eq!(remote.content("notes/a.md").as_deref(), Some("local A"));

    let (plan, _) = run(&engine);
    assert!(
        plan.actions.is_empty(),
        "echo suppression: {:?}",
        plan.summary()
    );

    // Edit, rename and delete on the computer; edit on Drive.
    std::thread::sleep(Duration::from_millis(15));
    write(&dir, "notes/a.md", "edited locally");
    fs::rename(dir.path().join("photo.jpg"), dir.path().join("renamed.jpg")).unwrap();
    fs::remove_file(dir.path().join("Docs/b.pdf")).unwrap();
    remote.write("drive.txt", "edited on drive");
    let (_, report) = run(&engine);
    assert!(report.all_done(), "{:?}", report.results);
    assert_eq!(
        remote.content("notes/a.md").as_deref(),
        Some("edited locally")
    );
    assert_eq!(remote.content("renamed.jpg").as_deref(), Some("jpeg bytes"));
    assert!(remote.trashed().contains(&"Docs/b.pdf".to_string()));
    assert_eq!(read(&dir, "drive.txt").as_deref(), Some("edited on drive"));
    assert!(run(&engine).0.actions.is_empty());

    // Drive trash → local recycle folder; no temp files left anywhere.
    remote.trash_at("drive.txt");
    run(&engine);
    assert!(!dir.path().join("drive.txt").exists());
    assert_eq!(
        read(&dir, ".drivesync-recycle/drive.txt").as_deref(),
        Some("edited on drive")
    );
    let temps: Vec<_> = walk(dir.path())
        .into_iter()
        .filter(|p| p.ends_with(".drivesync-part"))
        .collect();
    assert!(temps.is_empty(), "{temps:?}");
}

#[test]
fn an_unmounted_folder_pauses_the_engine_without_touching_drive() {
    let dir = TempDir::new().unwrap();
    write(&dir, "a.txt", "A");
    let remote = Arc::new(FakeRemoteStore::default());
    let base = Arc::new(InMemoryBaseStore::default());
    SyncEngine::new(Arc::new(store(&dir)), remote.clone(), base.clone());
    run(&SyncEngine::new(
        Arc::new(store(&dir)),
        remote.clone(),
        base.clone(),
    ));
    // Same folder, but "another volume" (simulated by a wrong id): must pause, never trash.
    let moved = FsLocalStore::new(
        dir.path(),
        volume_id(dir.path()).map(|v| v + 1),
        CancelFlag::new(),
    );
    let outcome = SyncEngine::new(Arc::new(moved), remote.clone(), base).sync(
        PairSettings::default(),
        stamp(),
        RunOptions::default(),
        &no_progress,
    );
    assert!(matches!(outcome, Ok(SyncOutcome::Paused(_))), "{outcome:?}");
    assert!(remote.trashed().is_empty());
}

#[test]
fn a_cancelled_scan_stops_the_run() {
    let dir = TempDir::new().unwrap();
    write(&dir, "a.txt", "A");
    let cancel = CancelFlag::new();
    cancel.cancel();
    let s = FsLocalStore::new(dir.path(), None, cancel);
    assert!(s.scan().unwrap_err().is_cancelled());
}

fn walk(dir: &std::path::Path) -> Vec<String> {
    let mut out = vec![];
    for e in fs::read_dir(dir).unwrap() {
        let e = e.unwrap();
        out.push(e.file_name().to_string_lossy().into_owned());
        if e.file_type().unwrap().is_dir() {
            out.extend(walk(&e.path()));
        }
    }
    out
}

// ---- Watcher ----

#[test]
fn the_watcher_reports_changes_and_ignores_the_engines_own_files() {
    let dir = TempDir::new().unwrap();
    fs::create_dir(dir.path().join("sub")).unwrap();
    let (tx, rx) = mpsc::channel();
    let errors = Arc::new(AtomicUsize::new(0));
    let e2 = errors.clone();
    let _w = PairWatcher::start(
        dir.path(),
        Duration::from_millis(200),
        move |paths| tx.send(paths).unwrap(),
        move |_| {
            e2.fetch_add(1, Ordering::SeqCst);
        },
    )
    .unwrap();
    // Let the watcher settle and drop anything it reports while registering.
    std::thread::sleep(Duration::from_millis(500));
    while rx.try_recv().is_ok() {}
    write(&dir, ".x.drivesync-part", "temp");
    write(&dir, ".drivesync-recycle/old.txt", "recycled");
    assert!(
        rx.recv_timeout(Duration::from_millis(800)).is_err(),
        "noise only"
    );
    write(&dir, "sub/new.txt", "hello");
    let changed = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("a real change in a subfolder");
    assert!(
        changed.contains(&dir.path().join("sub/new.txt")),
        "the changed path is reported: {changed:?}"
    );
    assert_eq!(errors.load(Ordering::SeqCst), 0);
}

#[test]
fn a_folder_summary_counts_what_a_sync_would_see() {
    let dir = TempDir::new().unwrap();
    write(&dir, "a.txt", "12345");
    write(&dir, "sub/b.txt", "123");
    write(&dir, "sub/deeper/c.txt", "1");
    write(&dir, ".DS_Store", "junk");
    write(&dir, "sub/.d.txt.drivesync-part", "half");
    write(&dir, ".drivesync-recycle/old.txt", "gone");
    #[cfg(unix)]
    std::os::unix::fs::symlink(dir.path().join("a.txt"), dir.path().join("link.txt")).unwrap();

    let s = summarize(dir.path(), 1000, Duration::from_secs(10)).unwrap();
    assert_eq!(
        s,
        FolderSummary {
            files: 3,
            folders: 2,
            bytes: 9,
            complete: true,
        }
    );

    let capped = summarize(dir.path(), 2, Duration::from_secs(10)).unwrap();
    assert!(!capped.complete, "stops at the entry limit");
    assert!(capped.files + capped.folders <= 2);

    assert!(summarize(&dir.path().join("missing"), 1000, Duration::from_secs(10)).is_err());
}
