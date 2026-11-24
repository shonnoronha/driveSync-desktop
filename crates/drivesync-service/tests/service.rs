//! The scheduler with a scripted host, and the whole app against the fake Drive and real folders.
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use drivesync_auth::{ClientConfig, GoogleAuth, MemoryStore, TokenStore};
use drivesync_core::*;
use drivesync_db::{AppDirs, PairStatus};
use drivesync_drive::fake::{FAKE_BASE_URL, FakeDrive};
use drivesync_drive::store::{KEY_PAIR_ID, KEY_ROLE, ROLE_PAIR};
use drivesync_drive::{BackoffPolicy, DriveClient, Http, StaticToken};
use drivesync_service::*;
use tempfile::TempDir;

fn wait_until(what: &str, timeout: Duration, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + timeout;
    while Instant::now() < end {
        if f() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("timed out waiting for {what}");
}

// ---- Scheduler ----

#[derive(Default)]
struct ScriptedHost {
    ids: Vec<String>,
    runs: Mutex<Vec<(String, Trigger)>>,
    concurrent: AtomicUsize,
    max_concurrent: AtomicUsize,
    run_time: Duration,
    results: Mutex<HashMap<String, RunResult>>,
}

impl Host for ScriptedHost {
    fn pair_ids(&self) -> Vec<String> {
        self.ids.clone()
    }
    fn run(&self, pair_id: &str, trigger: Trigger, _: &(dyn Fn(SyncProgress) + Sync)) -> RunResult {
        let now = self.concurrent.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_concurrent.fetch_max(now, Ordering::SeqCst);
        self.runs.lock().unwrap().push((pair_id.into(), trigger));
        std::thread::sleep(self.run_time);
        self.concurrent.fetch_sub(1, Ordering::SeqCst);
        self.results
            .lock()
            .unwrap()
            .get(pair_id)
            .cloned()
            .unwrap_or(RunResult::Completed {
                transfers: 0,
                new_conflicts: 0,
                failed: 0,
            })
    }
    fn on_progress(&self, _: &str, _: Option<SyncProgress>) {}
    fn on_finished(&self, _: &str, _: Trigger, _: &RunResult) {}
    fn interval(&self) -> Duration {
        Duration::from_secs(3600)
    }
}

fn host(ids: &[&str], run_ms: u64) -> Arc<ScriptedHost> {
    Arc::new(ScriptedHost {
        ids: ids.iter().map(|s| s.to_string()).collect(),
        run_time: Duration::from_millis(run_ms),
        ..Default::default()
    })
}

fn config(parallel: usize) -> SchedulerConfig {
    SchedulerConfig {
        parallel,
        tick: Duration::from_millis(50),
        first_retry: Duration::from_millis(200),
        max_retry: Duration::from_secs(1),
    }
}

#[test]
fn one_run_per_pair_and_a_trigger_during_a_run_runs_once_more() {
    let h = host(&["a"], 300);
    let s = Scheduler::new(h.clone(), config(2));
    s.start();
    s.request("a", Trigger::User);
    wait_until("first run", Duration::from_secs(2), || {
        !h.runs.lock().unwrap().is_empty()
    });
    for _ in 0..5 {
        s.request("a", Trigger::FileChange);
    }
    wait_until("second run", Duration::from_secs(3), || {
        h.runs.lock().unwrap().len() == 2
    });
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(
        h.runs.lock().unwrap().len(),
        2,
        "five triggers during a run collapse into one more run"
    );
    assert_eq!(h.max_concurrent.load(Ordering::SeqCst), 1);
    s.shutdown();
}

#[test]
fn at_most_parallel_pairs_run_at_once() {
    let h = host(&["a", "b", "c", "d"], 200);
    let s = Scheduler::new(h.clone(), config(2));
    s.start();
    s.request_all(Trigger::User);
    wait_until("all runs", Duration::from_secs(3), || {
        h.runs.lock().unwrap().len() == 4
    });
    assert_eq!(h.max_concurrent.load(Ordering::SeqCst), 2);
    s.shutdown();
}

#[test]
fn pause_holds_background_runs_but_not_user_requests() {
    let h = host(&["a", "b"], 10);
    let s = Scheduler::new(h.clone(), config(1));
    s.start();
    s.pause(None);
    s.request("a", Trigger::FileChange);
    s.request("b", Trigger::User);
    wait_until("user run", Duration::from_secs(2), || {
        h.runs.lock().unwrap().len() == 1
    });
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(h.runs.lock().unwrap()[0].0, "b");
    assert_eq!(h.runs.lock().unwrap().len(), 1, "a waits while paused");
    s.resume();
    wait_until("a after resume", Duration::from_secs(2), || {
        h.runs.lock().unwrap().iter().any(|(p, _)| p == "a")
    });
    s.shutdown();
}

#[test]
fn a_timed_pause_ends_by_itself() {
    let h = host(&["a"], 10);
    let s = Scheduler::new(h.clone(), config(1));
    s.start();
    s.pause(Some(Instant::now() + Duration::from_millis(300)));
    s.request("a", Trigger::Periodic);
    std::thread::sleep(Duration::from_millis(150));
    assert!(h.runs.lock().unwrap().is_empty());
    wait_until("run after the pause", Duration::from_secs(2), || {
        h.runs.lock().unwrap().len() == 1
    });
    s.shutdown();
}

#[test]
fn transient_failures_are_retried_with_backoff() {
    let h = host(&["a"], 10);
    h.results
        .lock()
        .unwrap()
        .insert("a".into(), RunResult::Retry("offline".into()));
    let s = Scheduler::new(h.clone(), config(1));
    s.start();
    s.request("a", Trigger::User);
    wait_until("retries", Duration::from_secs(3), || {
        h.runs.lock().unwrap().len() >= 3
    });
    let runs = h.runs.lock().unwrap().clone();
    assert!(
        runs[1..].iter().all(|(_, t)| *t == Trigger::Retry),
        "{runs:?}"
    );
    s.shutdown();
}

// ---- The app against the fake Drive ----

struct Rig {
    _home: TempDir,
    folders: TempDir,
    drive: Arc<FakeDrive>,
    app: Arc<App>,
}

#[derive(Default)]
struct Notices(Mutex<Vec<(NoticeKind, String)>>);

impl Notifier for Notices {
    fn notify(&self, kind: NoticeKind, title: &str, _body: &str) {
        self.0.lock().unwrap().push((kind, title.into()));
    }
}

fn rig() -> Rig {
    let home = TempDir::new().unwrap();
    let folders = TempDir::new_in(std::env::var("HOME").unwrap_or("/tmp".into()))
        .unwrap_or_else(|_| TempDir::new().unwrap());
    let drive = Arc::new(FakeDrive::new());
    let cancel = CancelFlag::new();
    let http = Http::new(
        drive.clone(),
        Arc::new(StaticToken("t".into())),
        BackoffPolicy::immediate(),
        cancel.clone(),
    );
    let client = Arc::new(DriveClient::with_base_url(Arc::new(http), FAKE_BASE_URL));
    let tokens = Arc::new(MemoryStore::default());
    tokens.save("refresh").unwrap();
    let auth = Arc::new(GoogleAuth::new(
        ClientConfig::google("id".into(), "secret".into()),
        tokens,
    ));
    let app = App::assemble(AppDirs::under(home.path()), auth, client, cancel).unwrap();
    app.update_settings(|s| {
        s.change_delay_seconds = 1;
        s.device_name = Some("Desk".into());
    })
    .unwrap();
    app.finish_sign_in(drivesync_auth::Account {
        id: "sub-1".into(),
        email: "user@example.com".into(),
    })
    .unwrap();
    Rig {
        _home: home,
        folders,
        drive,
        app,
    }
}

fn mk(dir: &TempDir, rel: &str) -> std::path::PathBuf {
    let p = dir.path().join(rel);
    std::fs::create_dir_all(&p).unwrap();
    p
}

fn add(
    app: &App,
    path: std::path::PathBuf,
    link: Option<String>,
) -> StoreResult<drivesync_db::SyncPair> {
    app.add_pair(AddPair {
        local_path: path,
        name: None,
        link_folder_id: link,
        settings: PairSettings::default(),
    })
}

#[test]
fn sign_in_finds_or_creates_one_root() {
    let r = rig();
    let root = r.app.root_id().unwrap();
    assert_eq!(r.drive.children("root").len(), 1);
    r.app
        .finish_sign_in(drivesync_auth::Account {
            id: "sub-1".into(),
            email: "user@example.com".into(),
        })
        .unwrap();
    assert_eq!(
        r.app.root_id().unwrap(),
        root,
        "a second sign-in reuses the root"
    );
    assert!(r.app.is_signed_in());
    assert_eq!(
        r.app.settings().account_email.as_deref(),
        Some("user@example.com")
    );
}

#[test]
fn adding_a_folder_creates_a_tagged_drive_folder_and_syncs_it() {
    let r = rig();
    r.app.start();
    let notes = mk(&r.folders, "Notes");
    std::fs::write(notes.join("a.md"), "hello").unwrap();
    let pair = add(&r.app, notes.clone(), None).unwrap();
    let folder = r.drive.file(&pair.drive_folder_id).unwrap();
    assert_eq!(folder.name, "Notes");
    assert_eq!(
        folder.app_properties.get(KEY_ROLE).map(String::as_str),
        Some(ROLE_PAIR)
    );
    assert_eq!(folder.app_properties.get(KEY_PAIR_ID), Some(&pair.id));
    wait_until("first upload", Duration::from_secs(10), || {
        r.drive.children(&pair.drive_folder_id).contains_key("a.md")
    });

    // A file saved later is picked up by the watcher, without any "sync now".
    std::fs::write(notes.join("b.md"), "later").unwrap();
    wait_until("watched upload", Duration::from_secs(10), || {
        r.drive.children(&pair.drive_folder_id).contains_key("b.md")
    });
    assert!(r.app.is_watching(&pair.id));

    // A file another device put in the Drive folder comes down on the next check.
    r.drive
        .add_file(&pair.drive_folder_id, "from-phone.txt", "phone");
    r.app.sync_now(&pair.id);
    wait_until("download", Duration::from_secs(10), || {
        notes.join("from-phone.txt").exists()
    });
    let p = r.app.pairs().unwrap().remove(0);
    assert_eq!(p.status, PairStatus::Idle);
    assert!(p.last_sync_at.is_some());
    r.app.stop();
}

#[test]
fn overlapping_system_and_home_folders_are_refused() {
    let r = rig();
    let notes = mk(&r.folders, "Notes");
    add(&r.app, notes.clone(), None).unwrap();
    assert!(add(&r.app, notes.clone(), None).is_err(), "the same folder");
    assert!(
        add(&r.app, mk(&r.folders, "Notes/sub"), None).is_err(),
        "a child"
    );
    assert!(
        add(&r.app, r.folders.path().to_path_buf(), None).is_err(),
        "a parent"
    );
    assert!(add(&r.app, "/etc".into(), None).is_err());
    if let Ok(home) = std::env::var("HOME") {
        assert!(add(&r.app, home.into(), None).is_err());
    }
    assert!(add(&r.app, r.folders.path().join("missing"), None).is_err());
}

#[test]
fn linking_an_existing_drive_sync_folder_reuses_its_pair_id_and_merges() {
    let r = rig();
    let root = r.app.root_id().unwrap();
    // The phone made this folder.
    let phone = r.drive.add_folder(
        &root,
        "Phone Notes",
        &[(KEY_ROLE, ROLE_PAIR), (KEY_PAIR_ID, "phone-pair-id")],
    );
    r.drive.add_file(&phone, "from-phone.md", "phone");
    let choices = r.app.drive_folders().unwrap();
    assert_eq!(choices.len(), 1);
    assert_eq!(choices[0].linked_by, None);
    let local = mk(&r.folders, "Notes");
    std::fs::write(local.join("mine.md"), "mine").unwrap();
    let pair = add(&r.app, local.clone(), Some(phone.clone())).unwrap();
    assert_eq!(pair.id, "phone-pair-id", "one pair id on every device");
    assert!(
        add(&r.app, mk(&r.folders, "Other"), Some(phone.clone())).is_err(),
        "a Drive folder links once"
    );
    match r.app.run_pair(&pair.id, Trigger::User, &|_| {}) {
        RunResult::Completed { .. } => {}
        other => panic!("{other:?}"),
    }
    assert!(local.join("from-phone.md").exists());
    assert!(r.drive.children(&phone).contains_key("mine.md"));
    assert_eq!(
        r.app.drive_folders().unwrap()[0].linked_by.as_deref(),
        Some("Notes")
    );
}

#[test]
fn a_vanished_folder_needs_attention_and_notifies_once() {
    let r = rig();
    let notices = Arc::new(Notices::default());
    r.app.set_notifier(notices.clone());
    let local = mk(&r.folders, "Docs");
    std::fs::write(local.join("a.txt"), "A").unwrap();
    let pair = add(&r.app, local.clone(), None).unwrap();
    r.app.run_pair(&pair.id, Trigger::User, &|_| {});
    std::fs::rename(&local, r.folders.path().join("Docs moved")).unwrap();
    for _ in 0..3 {
        assert!(matches!(
            r.app.run_pair(&pair.id, Trigger::Periodic, &|_| {}),
            RunResult::NeedsUser(_)
        ));
    }
    let p = r.app.pairs().unwrap().remove(0);
    assert_eq!(p.status, PairStatus::NeedsAttention);
    assert_eq!(
        notices.0.lock().unwrap().len(),
        1,
        "notified once, not every run"
    );
    assert!(
        r.drive
            .children(&pair.drive_folder_id)
            .contains_key("a.txt"),
        "nothing trashed on Drive"
    );

    // "Choose the folder again" at its new place: merge only, back to normal.
    r.app
        .relink_local(&pair.id, &r.folders.path().join("Docs moved"))
        .unwrap();
    assert!(matches!(
        r.app.run_pair(&pair.id, Trigger::User, &|_| {}),
        RunResult::Completed { .. }
    ));
    assert_eq!(r.app.pairs().unwrap()[0].status, PairStatus::Idle);
}

#[test]
fn removing_a_folder_never_touches_files_and_trashes_drive_only_when_asked() {
    let r = rig();
    let a = mk(&r.folders, "A");
    std::fs::write(a.join("keep.txt"), "x").unwrap();
    let pair = add(&r.app, a.clone(), None).unwrap();
    r.app.remove_pair(&pair.id, false).unwrap();
    assert!(a.join("keep.txt").exists());
    assert!(!r.drive.file(&pair.drive_folder_id).unwrap().trashed);
    let pair = add(&r.app, a.clone(), None).unwrap();
    r.app.remove_pair(&pair.id, true).unwrap();
    assert!(r.drive.file(&pair.drive_folder_id).unwrap().trashed);
    assert!(a.join("keep.txt").exists());
}

#[test]
fn sign_out_clears_the_app_but_not_the_files() {
    let r = rig();
    let a = mk(&r.folders, "A");
    std::fs::write(a.join("keep.txt"), "x").unwrap();
    add(&r.app, a.clone(), None).unwrap();
    r.app.update_settings(|s| s.accent = 0x123456).unwrap();
    r.app.sign_out().unwrap();
    assert!(r.app.pairs().unwrap().is_empty());
    assert!(!r.app.is_signed_in());
    assert_eq!(r.app.settings().accent, 0x123456, "appearance is kept");
    assert!(a.join("keep.txt").exists());
}
