//! The scheduler with a scripted host, and the whole app against the fake Drive and real folders.
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use drivesync_auth::{ClientConfig, GoogleAuth, MemoryStore, TokenStore};
use drivesync_core::*;
use drivesync_db::{AppDirs, PairStatus};
use drivesync_drive::fake::{FAKE_BASE_URL, FakeDrive};
use drivesync_drive::store::{KEY_PAIR_ID, KEY_ROLE, ROLE_PAIR};
use drivesync_drive::{BackoffPolicy, DriveClient, Http, StaticToken};
use drivesync_service::*;
use drivesync_vault::MasterSecret;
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
    pause_ends: AtomicUsize,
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
    fn on_pause_ended(&self) {
        self.pause_ends.fetch_add(1, Ordering::SeqCst);
    }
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
    let end = SystemTime::now() + Duration::from_millis(300);
    s.pause(Some(end));
    s.request("a", Trigger::Periodic);
    std::thread::sleep(Duration::from_millis(150));
    assert!(h.runs.lock().unwrap().is_empty());
    assert!(s.is_paused());
    assert_eq!(s.paused_until(), Some(end));
    wait_until("run after the pause", Duration::from_secs(2), || {
        h.runs.lock().unwrap().len() == 1
    });
    assert!(!s.is_paused());
    assert_eq!(s.paused_until(), None);
    wait_until("the host told", Duration::from_secs(2), || {
        h.pause_ends.load(Ordering::SeqCst) == 1
    });
    s.shutdown();
}

#[test]
fn the_next_periodic_check_is_one_interval_after_the_last() {
    let h = host(&["a"], 10);
    let s = Scheduler::new(h.clone(), config(1));
    let next = s.next_periodic();
    let left = next.duration_since(SystemTime::now()).unwrap();
    assert!(
        left > Duration::from_secs(3590) && left <= Duration::from_secs(3600),
        "{left:?}"
    );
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
struct Notices(Mutex<Vec<(NoticeKind, String)>>, Mutex<Vec<Option<String>>>);

impl Notifier for Notices {
    fn notify(&self, notice: Notice) {
        self.0.lock().unwrap().push((notice.kind, notice.title));
        self.1.lock().unwrap().push(notice.pair_id);
    }
}

fn rig() -> Rig {
    rig_on(Arc::new(FakeDrive::new()))
}

/// Another computer of the same account: its own folders and data, the same Drive.
fn rig_on(drive: Arc<FakeDrive>) -> Rig {
    let home = TempDir::new().unwrap();
    let folders = TempDir::new_in(std::env::var("HOME").unwrap_or("/tmp".into()))
        .unwrap_or_else(|_| TempDir::new().unwrap());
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
        private: false,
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
    assert_eq!(
        *notices.1.lock().unwrap(),
        [Some(pair.id.clone())],
        "the notice names its folder, so a click can open it"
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

#[test]
fn a_hold_starts_nothing_until_released() {
    let h = host(&["a"], 10);
    let s = Scheduler::new(h.clone(), config(1));
    s.start();
    s.hold();
    s.request("a", Trigger::User);
    std::thread::sleep(Duration::from_millis(300));
    assert!(
        h.runs.lock().unwrap().is_empty(),
        "not even a user request runs while the computer goes to sleep"
    );
    s.release();
    wait_until("run after release", Duration::from_secs(2), || {
        h.runs.lock().unwrap().len() == 1
    });
    s.shutdown();
}

fn last_sync(app: &App) -> Option<i64> {
    app.pairs().unwrap()[0].last_sync_at
}

fn idle(app: &App, id: &str) -> bool {
    !app.is_syncing(id) && last_sync(app).is_some()
}

#[test]
fn the_apps_own_writes_are_echoes_and_real_edits_are_not() {
    let r = rig();
    let local = mk(&r.folders, "Echo");
    std::fs::write(local.join("mine.txt"), "mine").unwrap();
    let pair = add(&r.app, local.clone(), None).unwrap();
    r.drive
        .add_file(&pair.drive_folder_id, "from-phone.txt", "phone");
    assert!(matches!(
        r.app.run_pair(&pair.id, Trigger::User, &|_| {}),
        RunResult::Completed { .. }
    ));
    let downloaded = local.join("from-phone.txt");
    assert!(downloaded.exists());
    assert!(
        r.app.is_echo(&pair.id, std::slice::from_ref(&downloaded)),
        "a download"
    );
    assert!(
        r.app.is_echo(&pair.id, &[local.join("mine.txt")]),
        "an upload"
    );
    assert!(
        r.app.is_echo(&pair.id, &[local.join("gone-again.tmp")]),
        "made and deleted before the run"
    );

    std::fs::write(&downloaded, "edited on this computer").unwrap();
    assert!(!r.app.is_echo(&pair.id, &[downloaded]), "an edit");
    std::fs::write(local.join("new.txt"), "new").unwrap();
    assert!(
        !r.app.is_echo(&pair.id, &[local.join("new.txt")]),
        "a new file"
    );
    std::fs::remove_file(local.join("mine.txt")).unwrap();
    assert!(
        !r.app.is_echo(&pair.id, &[local.join("mine.txt")]),
        "a delete"
    );
    assert!(
        !r.app
            .is_echo(&pair.id, &[r.folders.path().join("elsewhere.txt")]),
        "outside the folder"
    );
}

#[test]
fn a_download_does_not_start_another_run_but_an_edit_does() {
    let r = rig();
    r.app.start();
    let local = mk(&r.folders, "Quiet");
    std::fs::write(local.join("a.txt"), "A").unwrap();
    let pair = add(&r.app, local.clone(), None).unwrap();
    wait_until("first sync", Duration::from_secs(10), || {
        r.drive
            .children(&pair.drive_folder_id)
            .contains_key("a.txt")
            && idle(&r.app, &pair.id)
    });
    r.drive
        .add_file(&pair.drive_folder_id, "from-phone.txt", "phone");
    r.app.sync_now(&pair.id);
    wait_until("download", Duration::from_secs(10), || {
        local.join("from-phone.txt").exists()
    });
    wait_until("idle", Duration::from_secs(10), || idle(&r.app, &pair.id));
    std::thread::sleep(Duration::from_millis(300));
    let after_download = last_sync(&r.app);
    // The watcher waits one quiet second (the rig's change delay) before it reports.
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(
        last_sync(&r.app),
        after_download,
        "the download's own file events started no run"
    );

    std::fs::write(local.join("b.txt"), "B").unwrap();
    wait_until("edit uploaded", Duration::from_secs(10), || {
        r.drive
            .children(&pair.drive_folder_id)
            .contains_key("b.txt")
    });
    r.app.stop();
}

#[test]
fn sleep_holds_syncing_and_waking_up_catches_up() {
    let r = rig();
    r.app.start();
    let local = mk(&r.folders, "Sleepy");
    let pair = add(&r.app, local.clone(), None).unwrap();
    wait_until("first sync", Duration::from_secs(10), || {
        idle(&r.app, &pair.id)
    });
    std::thread::sleep(Duration::from_millis(300));

    r.app.prepare_for_sleep(Duration::from_secs(2));
    let before = last_sync(&r.app);
    r.drive.add_file(&pair.drive_folder_id, "x.txt", "x");
    r.app.sync_now(&pair.id);
    std::thread::sleep(Duration::from_millis(800));
    assert_eq!(last_sync(&r.app), before, "nothing runs while asleep");
    assert!(!local.join("x.txt").exists());

    r.app.woke_up();
    wait_until("catch-up after waking", Duration::from_secs(10), || {
        local.join("x.txt").exists()
    });
    r.app.stop();
}

#[test]
fn the_network_coming_back_starts_a_catch_up() {
    let r = rig();
    r.app.start();
    let local = mk(&r.folders, "Net");
    let pair = add(&r.app, local.clone(), None).unwrap();
    wait_until("first sync", Duration::from_secs(10), || {
        idle(&r.app, &pair.id)
    });
    std::thread::sleep(Duration::from_millis(300));
    r.drive.add_file(&pair.drive_folder_id, "y.txt", "y");
    r.app.network_changed(false);
    std::thread::sleep(Duration::from_millis(500));
    assert!(
        !local.join("y.txt").exists(),
        "going offline starts nothing"
    );
    r.app.network_changed(true);
    wait_until("catch-up when back online", Duration::from_secs(10), || {
        local.join("y.txt").exists()
    });
    r.app.stop();
}

struct Battery(std::sync::atomic::AtomicBool);

impl PowerStatus for Battery {
    fn battery_low(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

#[test]
fn a_low_battery_holds_background_syncs_but_not_sync_now() {
    let r = rig();
    let battery = Arc::new(Battery(false.into()));
    r.app.set_power(battery.clone());
    r.app.start();
    let local = mk(&r.folders, "Battery");
    let pair = add(&r.app, local.clone(), None).unwrap();
    wait_until("first sync", Duration::from_secs(10), || {
        idle(&r.app, &pair.id)
    });
    std::thread::sleep(Duration::from_millis(300));

    battery.0.store(true, Ordering::SeqCst);
    assert_eq!(r.app.waiting_reason(), Some(WaitReason::LowBattery));
    assert_eq!(r.app.overall(), Overall::Waiting(WaitReason::LowBattery));
    r.drive.add_file(&pair.drive_folder_id, "z.txt", "z");
    r.app.network_changed(true);
    std::thread::sleep(Duration::from_millis(800));
    assert!(!local.join("z.txt").exists(), "background syncs wait");
    r.app.sync_now(&pair.id);
    wait_until("sync now still runs", Duration::from_secs(10), || {
        local.join("z.txt").exists()
    });

    r.app
        .update_settings(|s| s.pause_on_low_battery = false)
        .unwrap();
    assert_eq!(r.app.waiting_reason(), None, "the setting turns it off");
    r.app.stop();
}

#[test]
fn the_overall_state_and_recent_files() {
    let r = rig();
    assert_eq!(r.app.overall(), Overall::NoFolders);
    let local = mk(&r.folders, "Recent");
    std::fs::write(local.join("mine.txt"), "mine").unwrap();
    let pair = add(&r.app, local.clone(), None).unwrap();
    r.drive
        .add_file(&pair.drive_folder_id, "from-phone.txt", "phone");
    r.app.run_pair(&pair.id, Trigger::User, &|_| {});
    assert_eq!(r.app.overall(), Overall::UpToDate);

    std::fs::write(local.join("mine.txt"), "mine, edited").unwrap();
    r.app.run_pair(&pair.id, Trigger::User, &|_| {});
    let recent = r.app.recent_files(5);
    let names: Vec<(&str, bool)> = recent
        .iter()
        .map(|f| (f.path.as_str(), f.downloaded))
        .collect();
    assert_eq!(
        names,
        [("mine.txt", false), ("from-phone.txt", true)],
        "newest first, each file once"
    );
    assert!(recent.iter().all(|f| f.pair_name == "Recent"));
    assert_eq!(r.app.recent_files(1).len(), 1);

    std::fs::remove_dir_all(&local).unwrap();
    r.app.run_pair(&pair.id, Trigger::User, &|_| {});
    assert_eq!(r.app.overall(), Overall::NeedsAttention { folders: 1 });

    assert_eq!(r.app.next_check(), None, "not started yet");
    r.app.start();
    let next = r.app.next_check().expect("started");
    assert!(next > SystemTime::now() && next <= SystemTime::now() + Duration::from_secs(15 * 60));
    r.app.pause_all(Some(Duration::from_secs(3600)));
    assert_eq!(r.app.overall(), Overall::Paused);
    assert_eq!(r.app.next_check(), None, "nothing is checked while paused");
    let until = r.app.paused_until().expect("a timed pause has an end");
    let left = until.duration_since(SystemTime::now()).unwrap();
    assert!(left > Duration::from_secs(3590) && left <= Duration::from_secs(3600));
    r.app.pause_all(None);
    assert!(r.app.is_paused());
    assert_eq!(r.app.paused_until(), None, "until resumed has no end");
    r.app.resume_all();
    assert!(!r.app.is_paused());
    r.app.stop();
}

#[test]
fn files_deleted_in_drive_are_counted_in_the_recycle_folder() {
    let r = rig();
    let local = mk(&r.folders, "Recycled");
    std::fs::write(local.join("a.txt"), "AAA").unwrap();
    std::fs::write(local.join("b.txt"), "B").unwrap();
    let pair = add(&r.app, local.clone(), None).unwrap();
    r.app.run_pair(&pair.id, Trigger::User, &|_| {});
    let empty = r.app.recycled(&pair.id).unwrap();
    assert_eq!((empty.files, empty.bytes, empty.complete), (0, 0, true));

    let a = r.drive.children(&pair.drive_folder_id)["a.txt"].clone();
    r.drive.set_trashed(&a, true);
    r.app.run_pair(&pair.id, Trigger::User, &|_| {});
    assert!(!local.join("a.txt").exists());
    let kept = r.app.recycled(&pair.id).unwrap();
    assert_eq!(
        (kept.files, kept.bytes),
        (1, 3),
        "the deleted file, kept here"
    );
}

#[test]
fn storage_is_asked_of_drive_and_kept_for_a_while() {
    let r = rig();
    let local = mk(&r.folders, "Big");
    std::fs::write(local.join("a.bin"), "0123456789").unwrap();
    let pair = add(&r.app, local, None).unwrap();
    r.app.run_pair(&pair.id, Trigger::User, &|_| {});
    r.drive.set_quota(Some(1_000), 0);
    let q = r.app.storage(Duration::ZERO).unwrap();
    assert_eq!((q.usage, q.limit), (10, Some(1_000)));

    r.drive.set_quota(Some(20), 0);
    assert_eq!(
        r.app.storage(Duration::from_secs(300)).unwrap().limit,
        Some(1_000),
        "kept for a while"
    );
    let fresh = r.app.storage(Duration::ZERO).unwrap();
    assert_eq!(fresh.limit, Some(20));
    assert!(fresh.fraction_used() > 0.49);

    r.app.sign_out().unwrap();
    assert!(
        r.app.storage(Duration::from_secs(300)).is_err(),
        "forgotten on sign-out"
    );
}

#[test]
fn closing_the_window_says_once_that_syncing_goes_on() {
    let r = rig();
    let notices = Arc::new(Notices::default());
    r.app.set_notifier(notices.clone());
    r.app.window_closed();
    r.app.window_closed();
    assert_eq!(
        *notices.0.lock().unwrap(),
        [(NoticeKind::Info, "Drive Sync is still syncing".to_string())]
    );

    let r = rig();
    let notices = Arc::new(Notices::default());
    r.app.set_notifier(notices.clone());
    r.app
        .update_settings(|s| s.keep_running_when_closed = false)
        .unwrap();
    r.app.window_closed();
    assert!(
        notices.0.lock().unwrap().is_empty(),
        "nothing keeps running, so nothing to say"
    );
}

// ---- Private folders ----

/// Makes the account's key the way the window does: the recovery kit, then its check.
fn make_key(app: &App) -> Vec<String> {
    let (words, quiz) = app.begin_vault().unwrap();
    let answers: Vec<(usize, String)> = quiz.iter().map(|&i| (i, words[i].clone())).collect();
    app.confirm_vault(&answers).unwrap();
    words
}

fn add_private(
    app: &App,
    path: std::path::PathBuf,
    link: Option<String>,
) -> StoreResult<drivesync_db::SyncPair> {
    app.add_pair(AddPair {
        private: true,
        local_path: path,
        name: None,
        link_folder_id: link,
        settings: PairSettings::default(),
    })
}

#[test]
fn the_recovery_kit_must_be_checked_before_the_key_is_kept() {
    let r = rig();
    let local = mk(&r.folders, "Secret");
    assert!(
        add_private(&r.app, local.clone(), None).is_err(),
        "no private folder before the recovery kit"
    );
    let (words, quiz) = r.app.begin_vault().unwrap();
    assert_eq!(words.len(), 24);
    let wrong: Vec<(usize, String)> = quiz.iter().map(|&i| (i, "wrong".to_string())).collect();
    assert!(r.app.confirm_vault(&wrong).is_err());
    assert_eq!(r.app.vault_id(), None, "nothing kept after a wrong answer");
    let right: Vec<(usize, String)> = quiz.iter().map(|&i| (i, words[i].clone())).collect();
    r.app.confirm_vault(&right).unwrap();
    assert!(r.app.vault_id().is_some());
    assert!(r.app.begin_vault().is_err(), "one key per account");
}

#[test]
fn a_private_folder_syncs_encrypted_to_a_second_computer_with_the_phrase() {
    let a = rig();
    let words = make_key(&a.app);
    let local_a = mk(&a.folders, "Journal");
    std::fs::write(local_a.join("day1.txt"), "dear diary").unwrap();
    let pair = add_private(&a.app, local_a.clone(), None).unwrap();
    assert_eq!(pair.vault_id, a.app.vault_id());
    a.app.run_pair(&pair.id, Trigger::User, &|_| {});

    // Drive: a private pair folder, and only encrypted bytes.
    let folder = a.drive.file(&pair.drive_folder_id).unwrap();
    assert_eq!(
        folder.app_properties.get("role").map(String::as_str),
        Some("privatePair")
    );
    assert_eq!(
        folder.app_properties.get("vaultId"),
        a.app.vault_id().as_ref()
    );
    let file = a.drive.children(&pair.drive_folder_id)["day1.txt"].clone();
    assert!(
        !a.drive
            .bytes(&file)
            .unwrap()
            .windows(10)
            .any(|w| w == b"dear diary")
    );

    // A second computer sees the folder, but can't link it without the phrase.
    let b = rig_on(a.drive.clone());
    let choice = b
        .app
        .drive_folders()
        .unwrap()
        .into_iter()
        .find(|c| c.folder.folder_id == pair.drive_folder_id)
        .unwrap();
    assert!(choice.folder.vault_id.is_some());
    let local_b = mk(&b.folders, "Journal");
    assert!(add_private(&b.app, local_b.clone(), Some(pair.drive_folder_id.clone())).is_err());

    // With the phrase (typed messily), it links, and the file arrives readable.
    b.app
        .restore_vault(&format!("  {}  ", words.join("  ").to_uppercase()))
        .unwrap();
    let linked = add(&b.app, local_b.clone(), Some(pair.drive_folder_id.clone())).unwrap();
    assert_eq!(linked.id, pair.id);
    assert_eq!(linked.vault_id, pair.vault_id, "linking keeps it private");
    b.app.run_pair(&linked.id, Trigger::User, &|_| {});
    assert_eq!(
        std::fs::read_to_string(local_b.join("day1.txt")).unwrap(),
        "dear diary"
    );
}

#[test]
fn another_phrase_or_no_key_never_opens_or_touches_a_private_folder() {
    let a = rig();
    let words = make_key(&a.app);
    let local_a = mk(&a.folders, "Vault");
    std::fs::write(local_a.join("x.txt"), "x").unwrap();
    let pair = add_private(&a.app, local_a, None).unwrap();
    a.app.run_pair(&pair.id, Trigger::User, &|_| {});

    // A computer with a different key can't link it.
    let c = rig_on(a.drive.clone());
    make_key(&c.app);
    let local_c = mk(&c.folders, "Vault");
    assert!(add(&c.app, local_c, Some(pair.drive_folder_id.clone())).is_err());

    // A computer that had the key and lost it (the keyring was wiped): the folder pauses, nothing is deleted.
    let b = rig_on(a.drive.clone());
    b.app.restore_vault(&words.join(" ")).unwrap();
    let local_b = mk(&b.folders, "Vault");
    let linked = add(&b.app, local_b.clone(), Some(pair.drive_folder_id.clone())).unwrap();
    b.app.run_pair(&linked.id, Trigger::User, &|_| {});
    assert!(local_b.join("x.txt").exists());
    // A fresh key store stands in for the wiped keyring.
    b.app.set_vault_store(Arc::new(|_: &str| {
        Arc::new(MemoryStore::default()) as Arc<dyn TokenStore>
    }));
    assert_eq!(b.app.vault_id(), None);
    std::fs::remove_file(local_b.join("x.txt")).unwrap();
    assert!(matches!(
        b.app.run_pair(&linked.id, Trigger::User, &|_| {}),
        RunResult::NeedsUser(_)
    ));
    let paused = b.app.pairs().unwrap().remove(0);
    assert_eq!(paused.status, PairStatus::NeedsAttention);
    assert!(paused.status_detail.unwrap().contains("recovery phrase"));
    let id = a.drive.children(&pair.drive_folder_id)["x.txt"].clone();
    assert!(
        !a.drive.file(&id).unwrap().trashed,
        "the local delete wasn't sent while locked"
    );

    // A phrase that doesn't open it is refused; the right one unlocks it.
    let other = MasterSecret::generate().phrase().to_text().to_string();
    assert!(b.app.restore_vault(&other).is_err());
    b.app.restore_vault(&words.join(" ")).unwrap();
    assert_eq!(b.app.vault_id(), a.app.vault_id());
}

fn zip_text(path: &std::path::Path) -> HashMap<String, String> {
    use std::io::Read;
    let mut zip = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
    let mut out = HashMap::new();
    for i in 0..zip.len() {
        let mut f = zip.by_index(i).unwrap();
        let mut text = String::new();
        f.read_to_string(&mut text).unwrap();
        out.insert(f.name().unwrap().to_string(), text);
    }
    out
}

#[test]
fn exported_logs_hide_locations_the_account_and_optionally_names() {
    let r = rig();
    let local = mk(&r.folders, "Private");
    std::fs::write(local.join("secret-plan.txt"), "x").unwrap();
    let pair = add(&r.app, local.clone(), None).unwrap();
    r.app.run_pair(&pair.id, Trigger::User, &|_| {});
    std::fs::create_dir_all(&r.app.dirs.logs).unwrap();
    std::fs::write(
        r.app.dirs.logs.join("drive-sync.log.2026-11-25"),
        format!(
            "WARN can't watch {}/secret-plan.txt: denied\nINFO signed in as user@example.com\n",
            local.display()
        ),
    )
    .unwrap();
    let out = TempDir::new().unwrap();

    let hidden = out.path().join("hidden.zip");
    r.app.export_diagnostics(&hidden, true).unwrap();
    let files = zip_text(&hidden);
    for name in [
        "about.txt",
        "folders.csv",
        "activity.csv",
        "logs/drive-sync.log.2026-11-25",
    ] {
        assert!(files.contains_key(name), "{name} in {:?}", files.keys());
    }
    let all: String = files.values().cloned().collect();
    let local_text = local.display().to_string();
    for private in [
        local_text.as_str(),
        "user@example.com",
        "secret-plan",
        "Private",
    ] {
        assert!(!all.contains(private), "{private} leaked:\n{all}");
    }
    assert!(all.contains("<folder 1>/"), "{all}");
    assert!(
        files["activity.csv"].contains(".txt"),
        "extensions are kept"
    );
    assert!(!out.path().join("hidden.zip.part").exists());

    let named = out.path().join("named.zip");
    r.app.export_diagnostics(&named, false).unwrap();
    let all: String = zip_text(&named).values().cloned().collect();
    assert!(all.contains("secret-plan.txt"), "names shown when asked");
    assert!(!all.contains(local_text.as_str()), "locations never shown");
    assert!(!all.contains("user@example.com"));
}
