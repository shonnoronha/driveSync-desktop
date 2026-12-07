//! The app graph: everything wired together once (manual dependency injection), shared by the desktop app and
//! the command-line tool. Owns the database, settings, sign-in, the Drive client, the scheduler and the file
//! watchers, and turns user requests into safe operations.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant, SystemTime};

use drivesync_auth::{Account, ClientConfig, GoogleAuth, KeyringStore, TokenStore};
use drivesync_core::*;
use drivesync_db::*;
use drivesync_drive::{
    AuthProvider, DriveClient, DriveRemoteStore, DriveSyncFolders, FolderStatus, PairFolder,
    StorageQuota,
};
use drivesync_local::{FolderSummary, FsLocalStore, PairWatcher, WatchError, volume_id};

use crate::runner::{PairRunner, RunResult, SyncStores};
use crate::scheduler::{Host, Scheduler, SchedulerConfig, Trigger};

/// Something happened that a UI may want to show.
#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    PairsChanged,
    Progress {
        pair_id: String,
        progress: Option<SyncProgress>,
    },
    RunFinished {
        pair_id: String,
    },
    AccountChanged,
    PausedChanged,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoticeKind {
    NeedsAttention,
    Conflicts,
    Errors,
    /// A one-time hint (the window closed but syncing goes on).
    Info,
}

/// One desktop notification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub kind: NoticeKind,
    pub title: String,
    pub body: String,
    /// The folder it is about, so clicking it can open that folder.
    pub pair_id: Option<String>,
}

/// Desktop notifications. Called only when something changed, never every run.
pub trait Notifier: Send + Sync {
    fn notify(&self, notice: Notice);
}

/// Network facts from the OS (NetworkManager on Linux).
pub trait NetworkStatus: Send + Sync {
    fn is_metered(&self) -> bool;
}

/// Power facts from the OS (UPower on Linux).
pub trait PowerStatus: Send + Sync {
    /// Running on a low battery that is not charging.
    fn battery_low(&self) -> bool;
}

/// Why background syncing is waiting although it isn't paused ("Sync now" still runs).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitReason {
    Metered,
    LowBattery,
}

/// The app's state in one word, for the tray icon and its status line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Overall {
    SignedOut,
    NoFolders,
    UpToDate,
    Syncing {
        folders: usize,
    },
    Paused,
    Waiting(WaitReason),
    /// Folders paused by a safety rule or waiting for a delete confirmation.
    NeedsAttention {
        folders: usize,
    },
    /// Folders where some files didn't sync.
    Errors {
        folders: usize,
    },
}

/// A file the last syncs uploaded or downloaded (the tray's "Recent files").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentFile {
    pub pair_id: String,
    pub pair_name: String,
    pub path: String,
    pub downloaded: bool,
    pub time: i64,
}

pub struct AddPair {
    pub local_path: PathBuf,
    /// Defaults to the local folder's name.
    pub name: Option<String>,
    /// Link this existing Drive Sync folder instead of creating one.
    pub link_folder_id: Option<String>,
    pub settings: PairSettings,
}

/// A Drive Sync folder offered in "Add folder".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriveFolderChoice {
    pub folder: PairFolder,
    /// Already linked to a folder on this computer.
    pub linked_by: Option<String>,
}

pub struct App {
    me: Weak<App>,
    pub dirs: AppDirs,
    pub db: Arc<Db>,
    settings: Mutex<Settings>,
    pub auth: Arc<GoogleAuth>,
    pub client: Arc<DriveClient>,
    folders: DriveSyncFolders,
    cancel: CancelFlag,
    runner: PairRunner,
    scheduler: OnceLock<Arc<Scheduler>>,
    watchers: Mutex<HashMap<String, PairWatcher>>,
    progress: Mutex<HashMap<String, SyncProgress>>,
    listeners: Mutex<Vec<Arc<dyn Fn(&Event) + Send + Sync>>>,
    notifier: Mutex<Option<Arc<dyn Notifier>>>,
    network: Mutex<Option<Arc<dyn NetworkStatus>>>,
    power: Mutex<Option<Arc<dyn PowerStatus>>>,
    /// Pairs whose folder couldn't be watched because Linux's watch limit was reached.
    watch_limited: Mutex<HashSet<String>>,
    /// The account's storage, as last asked.
    storage: Mutex<Option<(Instant, StorageQuota)>>,
    /// Watcher paths that arrived while their pair was syncing; checked once the run ends.
    pending_changes: Mutex<HashMap<String, Vec<PathBuf>>>,
    started: Mutex<bool>,
    stopping: AtomicBool,
}

struct Stores {
    client: Arc<DriveClient>,
    cancel: CancelFlag,
}

impl SyncStores for Stores {
    fn local(&self, pair: &SyncPair) -> Arc<dyn LocalStore> {
        Arc::new(FsLocalStore::new(
            &pair.local_path,
            pair.local_volume,
            self.cancel.clone(),
        ))
    }

    fn remote(&self, pair: &SyncPair) -> Arc<dyn RemoteStore> {
        Arc::new(DriveRemoteStore::new(
            self.client.clone(),
            pair.drive_folder_id.clone(),
        ))
    }
}

struct AppHost(Weak<App>);

impl Host for AppHost {
    fn pair_ids(&self) -> Vec<String> {
        self.0
            .upgrade()
            .map(|a| a.enabled_pair_ids())
            .unwrap_or_default()
    }

    fn run(
        &self,
        pair_id: &str,
        trigger: Trigger,
        progress: &(dyn Fn(SyncProgress) + Sync),
    ) -> RunResult {
        match self.0.upgrade() {
            Some(app) => app.run_pair(pair_id, trigger, progress),
            None => RunResult::Cancelled,
        }
    }

    fn on_progress(&self, pair_id: &str, progress: Option<SyncProgress>) {
        if let Some(app) = self.0.upgrade() {
            {
                let mut map = app.progress.lock().unwrap();
                match progress {
                    Some(p) => map.insert(pair_id.to_string(), p),
                    None => map.remove(pair_id),
                };
            }
            app.emit(&Event::Progress {
                pair_id: pair_id.to_string(),
                progress,
            });
        }
    }

    fn on_finished(&self, pair_id: &str, _trigger: Trigger, _result: &RunResult) {
        if let Some(app) = self.0.upgrade() {
            let pending = app.pending_changes.lock().unwrap().remove(pair_id);
            if let Some(paths) = pending {
                app.files_changed(pair_id, paths);
            }
            // A folder that couldn't be watched (back again, or the watch limit raised): try once more.
            if !app.is_watching(pair_id) {
                app.refresh_watchers();
            }
            app.emit(&Event::RunFinished {
                pair_id: pair_id.to_string(),
            });
            app.emit(&Event::PairsChanged);
        }
    }

    fn background_blocked(&self) -> bool {
        self.0
            .upgrade()
            .is_some_and(|a| a.waiting_reason().is_some())
    }

    fn on_pause_ended(&self) {
        if let Some(app) = self.0.upgrade() {
            app.emit(&Event::PausedChanged);
        }
    }

    fn interval(&self) -> Duration {
        let minutes = self
            .0
            .upgrade()
            .map(|a| a.settings().sync_interval_minutes)
            .unwrap_or(15);
        Duration::from_secs(u64::from(minutes) * 60)
    }
}

/// Folders that must never be synced as a whole.
fn is_forbidden_root(path: &Path) -> bool {
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if home.as_deref() == Some(path) || path.parent().is_none() {
        return true;
    }
    #[cfg(unix)]
    {
        const SYSTEM: [&str; 12] = [
            "/bin", "/boot", "/dev", "/etc", "/lib", "/proc", "/root", "/run", "/sbin", "/sys",
            "/usr", "/var",
        ];
        if SYSTEM
            .iter()
            .any(|s| path == Path::new(s) || path.starts_with(s))
        {
            return true;
        }
    }
    false
}

impl App {
    /// The real app: keyring-backed sign-in and the real Drive.
    pub fn open(dirs: AppDirs) -> StoreResult<Arc<App>> {
        dirs.create_all()?;
        let cancel = CancelFlag::new();
        let auth = Arc::new(GoogleAuth::new(
            ClientConfig::built_in(),
            Arc::new(KeyringStore::new()) as Arc<dyn TokenStore>,
        ));
        let client =
            drivesync_drive::real_client(auth.clone() as Arc<dyn AuthProvider>, cancel.clone());
        Self::assemble(dirs, auth, client, cancel)
    }

    /// For tests: any sign-in and Drive client (e.g. the fake Drive). The client must use `cancel`.
    pub fn assemble(
        dirs: AppDirs,
        auth: Arc<GoogleAuth>,
        client: Arc<DriveClient>,
        cancel: CancelFlag,
    ) -> StoreResult<Arc<App>> {
        dirs.create_all()?;
        let db = Db::open(&dirs.database())?;
        let settings = Settings::load(&dirs.settings());
        let stores = Arc::new(Stores {
            client: client.clone(),
            cancel: cancel.clone(),
        });
        Ok(Arc::new_cyclic(|me| App {
            me: me.clone(),
            folders: DriveSyncFolders::new(client.clone()),
            runner: PairRunner::new(db.clone(), stores),
            dirs,
            db,
            settings: Mutex::new(settings),
            auth,
            client,
            cancel,
            scheduler: OnceLock::new(),
            watchers: Mutex::default(),
            progress: Mutex::default(),
            listeners: Mutex::default(),
            notifier: Mutex::default(),
            network: Mutex::default(),
            power: Mutex::default(),
            watch_limited: Mutex::default(),
            storage: Mutex::default(),
            pending_changes: Mutex::default(),
            started: Mutex::new(false),
            stopping: AtomicBool::new(false),
        }))
    }

    pub fn cancel_flag(&self) -> &CancelFlag {
        &self.cancel
    }

    // ---- Events, notifications, network ----

    pub fn subscribe(&self, listener: impl Fn(&Event) + Send + Sync + 'static) {
        self.listeners.lock().unwrap().push(Arc::new(listener));
    }

    fn emit(&self, event: &Event) {
        let listeners: Vec<_> = self.listeners.lock().unwrap().clone();
        for l in listeners {
            l(event);
        }
    }

    pub fn set_notifier(&self, notifier: Arc<dyn Notifier>) {
        *self.notifier.lock().unwrap() = Some(notifier);
    }

    pub fn set_power(&self, power: Arc<dyn PowerStatus>) {
        *self.power.lock().unwrap() = Some(power);
    }

    /// Why background syncs are waiting right now, if they are (and not paused).
    pub fn waiting_reason(&self) -> Option<WaitReason> {
        let settings = self.settings();
        if settings.pause_on_metered
            && self
                .network
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|n| n.is_metered())
        {
            return Some(WaitReason::Metered);
        }
        if settings.pause_on_low_battery
            && self
                .power
                .lock()
                .unwrap()
                .as_ref()
                .is_some_and(|p| p.battery_low())
        {
            return Some(WaitReason::LowBattery);
        }
        None
    }

    pub fn set_network(&self, network: Arc<dyn NetworkStatus>) {
        *self.network.lock().unwrap() = Some(network);
    }

    fn notify(&self, kind: NoticeKind, title: &str, body: &str, pair_id: Option<&str>) {
        if !self.settings().notifications {
            return;
        }
        if let Some(n) = self.notifier.lock().unwrap().clone() {
            n.notify(Notice {
                kind,
                title: title.into(),
                body: body.into(),
                pair_id: pair_id.map(String::from),
            });
        }
    }

    // ---- Settings and account ----

    pub fn settings(&self) -> Settings {
        self.settings.lock().unwrap().clone()
    }

    pub fn update_settings(&self, change: impl FnOnce(&mut Settings)) -> StoreResult<Settings> {
        let mut s = self.settings.lock().unwrap();
        change(&mut s);
        s.save(&self.dirs.settings())?;
        Ok(s.clone())
    }

    pub fn is_signed_in(&self) -> bool {
        self.settings().account_id.is_some() && self.auth.is_signed_in()
    }

    /// Interactive sign-in, then the Drive Sync root is found (never duplicated) or created.
    pub fn sign_in(
        &self,
        open_browser: impl FnOnce(&str) -> StoreResult<()>,
        cancel: &CancelFlag,
    ) -> StoreResult<Account> {
        let account = drivesync_auth::sign_in(&self.auth, open_browser, cancel)?;
        self.finish_sign_in(account)
    }

    /// After tokens are stored: remember the account and find or create the root.
    pub fn finish_sign_in(&self, account: Account) -> StoreResult<Account> {
        let root = self.folders.find_or_create_root()?;
        self.update_settings(|s| {
            s.account_email = Some(account.email.clone());
            s.account_id = Some(account.id.clone());
            s.root_folder_id = Some(root.clone());
        })?;
        self.emit(&Event::AccountChanged);
        Ok(account)
    }

    /// Stops syncing, revokes Drive access (best effort offline) and clears the app's data. Files stay put.
    pub fn sign_out(&self) -> StoreResult<()> {
        self.cancel.cancel();
        self.watchers.lock().unwrap().clear();
        if let Some(s) = self.scheduler.get() {
            s.pause(None);
        }
        let _ = self.auth.sign_out();
        *self.storage.lock().unwrap() = None;
        self.db.clear_all()?;
        let keep = self.settings();
        self.update_settings(|s| {
            *s = Settings {
                theme: keep.theme,
                accent: keep.accent,
                pure_black: keep.pure_black,
                ..Settings::default()
            };
        })?;
        self.cancel.reset();
        if let Some(s) = self.scheduler.get() {
            s.resume();
        }
        self.emit(&Event::AccountChanged);
        self.emit(&Event::PairsChanged);
        Ok(())
    }

    /// The Google account's storage, asked of Drive at most every `max_age`.
    pub fn storage(&self, max_age: Duration) -> StoreResult<StorageQuota> {
        if let Some((at, quota)) = *self.storage.lock().unwrap()
            && at.elapsed() < max_age
        {
            return Ok(quota);
        }
        if !self.is_signed_in() {
            return Err(StoreError::auth("Not signed in"));
        }
        let quota = self.client.storage_quota()?;
        *self.storage.lock().unwrap() = Some((Instant::now(), quota));
        Ok(quota)
    }

    pub fn root_id(&self) -> StoreResult<String> {
        self.settings()
            .root_folder_id
            .ok_or_else(|| StoreError::auth("Sign in first"))
    }

    pub fn root_status(&self) -> StoreResult<FolderStatus> {
        self.folders.status(&self.root_id()?)
    }

    // ---- Pairs ----

    pub fn pairs(&self) -> StoreResult<Vec<SyncPair>> {
        self.db.pairs()
    }

    fn enabled_pair_ids(&self) -> Vec<String> {
        self.db
            .pairs()
            .unwrap_or_default()
            .into_iter()
            .filter(|p| p.enabled)
            .map(|p| p.id)
            .collect()
    }

    pub fn progress(&self, pair_id: &str) -> Option<SyncProgress> {
        self.progress.lock().unwrap().get(pair_id).copied()
    }

    pub fn is_syncing(&self, pair_id: &str) -> bool {
        self.progress.lock().unwrap().contains_key(pair_id)
    }

    /// Existing Drive Sync folders, for "link an existing folder" (e.g. one the phone created).
    pub fn drive_folders(&self) -> StoreResult<Vec<DriveFolderChoice>> {
        let root = self.root_id()?;
        let linked: HashMap<String, String> = self
            .db
            .pairs()?
            .into_iter()
            .map(|p| (p.drive_folder_id, p.name))
            .collect();
        Ok(self
            .folders
            .pair_folders(&root)?
            .into_iter()
            .map(|f| DriveFolderChoice {
                linked_by: linked.get(&f.folder_id).cloned(),
                folder: f,
            })
            .collect())
    }

    /// Checks a local folder for "Add folder": it must exist, not be a system folder or the home folder, and not
    /// overlap a folder that is already synced (the same, a parent or a child: that would loop, FR-P7).
    pub fn validate_local_folder(
        &self,
        path: &Path,
        ignore_pair: Option<&str>,
    ) -> StoreResult<PathBuf> {
        let canonical = std::fs::canonicalize(path)
            .map_err(|e| StoreError::io(format!("{} can't be opened: {e}", path.display())))?;
        if !canonical.is_dir() {
            return Err(StoreError::io(format!(
                "{} is not a folder",
                canonical.display()
            )));
        }
        if is_forbidden_root(&canonical) {
            return Err(StoreError::io("Choose a folder inside your home folder, not the home folder itself or a system folder.".to_string()));
        }
        if canonical.starts_with(&self.dirs.data) || canonical.starts_with(&self.dirs.config) {
            return Err(StoreError::io(
                "That folder holds Drive Sync's own data.".to_string(),
            ));
        }
        for p in self.db.pairs()? {
            if Some(p.id.as_str()) == ignore_pair {
                continue;
            }
            let other = PathBuf::from(&p.local_path);
            if canonical == other || canonical.starts_with(&other) || other.starts_with(&canonical)
            {
                return Err(StoreError::io(format!(
                    "That folder overlaps \"{}\", which is already synced.",
                    p.name
                )));
            }
        }
        Ok(canonical)
    }

    pub fn add_pair(&self, request: AddPair) -> StoreResult<SyncPair> {
        let path = self.validate_local_folder(&request.local_path, None)?;
        let root = self.root_id()?;
        let local_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "Folder".into());
        let name = request
            .name
            .filter(|n| !n.trim().is_empty())
            .unwrap_or(local_name.clone());
        let (pair_id, folder_id) = match request.link_folder_id {
            Some(folder_id) => {
                if self
                    .db
                    .pairs()?
                    .iter()
                    .any(|p| p.drive_folder_id == folder_id)
                {
                    return Err(StoreError::io(
                        "That Drive folder is already linked to a folder on this computer.",
                    ));
                }
                // Reuse the folder's pair id, so the same pair has one id on every device.
                let existing = self
                    .folders
                    .pair_folders(&root)?
                    .into_iter()
                    .find(|f| f.folder_id == folder_id);
                let id = existing.and_then(|f| f.pair_id).unwrap_or_else(new_pair_id);
                (id, folder_id)
            }
            None => {
                let id = new_pair_id();
                let folder = self.folders.create_pair_folder(&root, &local_name, &id)?;
                (id, folder.folder_id)
            }
        };
        if self.db.pair(&pair_id)?.is_some() {
            return Err(StoreError::io(
                "That Drive folder is already linked to a folder on this computer.",
            ));
        }
        let pair = SyncPair {
            id: pair_id,
            name,
            local_path: path.to_string_lossy().into_owned(),
            local_volume: volume_id(&path),
            drive_folder_id: folder_id,
            settings: request.settings,
            enabled: true,
            has_base: false,
            status: PairStatus::Idle,
            status_detail: None,
            last_sync_at: None,
            created_at: now_ms(),
        };
        self.db.insert_pair(&pair)?;
        self.refresh_watchers();
        self.emit(&Event::PairsChanged);
        self.sync_now(&pair.id);
        Ok(pair)
    }

    /// Never touches files on this computer. The Drive folder goes to Drive trash only when asked.
    pub fn remove_pair(&self, pair_id: &str, trash_drive_folder: bool) -> StoreResult<()> {
        let pair = self
            .db
            .pair(pair_id)?
            .ok_or_else(|| StoreError::io("No such folder"))?;
        if trash_drive_folder {
            self.folders.trash_folder(&pair.drive_folder_id)?;
        }
        self.db.delete_pair(pair_id)?;
        self.watchers.lock().unwrap().remove(pair_id);
        self.emit(&Event::PairsChanged);
        Ok(())
    }

    pub fn set_pair_enabled(&self, pair_id: &str, enabled: bool) -> StoreResult<()> {
        self.db.set_enabled(pair_id, enabled)?;
        self.refresh_watchers();
        self.emit(&Event::PairsChanged);
        if enabled {
            self.sync_now(pair_id);
        }
        Ok(())
    }

    pub fn update_pair(
        &self,
        pair_id: &str,
        name: &str,
        settings: PairSettings,
    ) -> StoreResult<()> {
        self.db.update_pair_settings(pair_id, name, &settings)?;
        self.emit(&Event::PairsChanged);
        self.sync_now(pair_id);
        Ok(())
    }

    /// "Choose the folder again" (moved, renamed, other drive): drops the base, so the next run only merges.
    pub fn relink_local(&self, pair_id: &str, path: &Path) -> StoreResult<()> {
        let path = self.validate_local_folder(path, Some(pair_id))?;
        self.db.relink(
            pair_id,
            Some((&path.to_string_lossy(), volume_id(&path))),
            None,
        )?;
        self.refresh_watchers();
        self.emit(&Event::PairsChanged);
        self.sync_now(pair_id);
        Ok(())
    }

    /// "Recreate the Drive folder" after it was trashed or deleted: a new folder, merge-only next run.
    pub fn recreate_drive_folder(&self, pair_id: &str) -> StoreResult<()> {
        let pair = self
            .db
            .pair(pair_id)?
            .ok_or_else(|| StoreError::io("No such folder"))?;
        let local_name = Path::new(&pair.local_path)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or(pair.name.clone());
        let folder = self
            .folders
            .create_pair_folder(&self.root_id()?, &local_name, &pair.id)?;
        self.db.relink(pair_id, None, Some(&folder.folder_id))?;
        self.emit(&Event::PairsChanged);
        self.sync_now(pair_id);
        Ok(())
    }

    /// "Restore instead of deleting": forget the base, so missing files are copied back instead of deleted.
    pub fn restore_instead_of_deleting(&self, pair_id: &str) -> StoreResult<()> {
        self.db.relink(pair_id, None, None)?;
        self.emit(&Event::PairsChanged);
        self.sync_now(pair_id);
        Ok(())
    }

    pub fn confirm_deletes(&self, pair_id: &str) {
        self.request(pair_id, Trigger::ConfirmDeletes);
    }

    /// The user's answer to a pending conflict; the next run applies it.
    pub fn answer_conflict(
        &self,
        pair_id: &str,
        path: &str,
        policy: ConflictPolicy,
    ) -> StoreResult<()> {
        self.db.set_resolution(pair_id, path, policy)?;
        self.sync_now(pair_id);
        Ok(())
    }

    pub fn sync_now(&self, pair_id: &str) {
        self.request(pair_id, Trigger::User);
    }

    pub fn sync_all(&self) {
        for id in self.enabled_pair_ids() {
            self.request(&id, Trigger::User);
        }
    }

    fn request(&self, pair_id: &str, trigger: Trigger) {
        if let Some(s) = self.scheduler.get() {
            s.request(pair_id, trigger);
        }
    }

    pub fn pause_all(&self, for_how_long: Option<Duration>) {
        if let Some(s) = self.scheduler.get() {
            s.pause(for_how_long.map(|d| SystemTime::now() + d));
        }
        self.emit(&Event::PausedChanged);
    }

    /// When every folder is next fully checked; `None` before starting and while paused.
    pub fn next_check(&self) -> Option<SystemTime> {
        let s = self.scheduler.get()?;
        (!s.is_paused()).then(|| s.next_periodic())
    }

    /// When a timed pause ends; `None` when not paused, or paused until resumed.
    pub fn paused_until(&self) -> Option<SystemTime> {
        self.scheduler.get().and_then(|s| s.paused_until())
    }

    pub fn resume_all(&self) {
        if let Some(s) = self.scheduler.get() {
            s.resume();
        }
        self.emit(&Event::PausedChanged);
    }

    pub fn is_paused(&self) -> bool {
        self.scheduler.get().is_some_and(|s| s.is_paused())
    }

    /// Everything in one word, most urgent first: paused, syncing, needs attention, errors, waiting.
    pub fn overall(&self) -> Overall {
        if !self.is_signed_in() {
            return Overall::SignedOut;
        }
        if self.is_paused() {
            return Overall::Paused;
        }
        let pairs: Vec<SyncPair> = self
            .pairs()
            .unwrap_or_default()
            .into_iter()
            .filter(|p| p.enabled)
            .collect();
        let count = |f: &dyn Fn(&SyncPair) -> bool| pairs.iter().filter(|p| f(p)).count();
        let syncing = count(&|p| self.is_syncing(&p.id));
        let attention = count(&|p| {
            matches!(
                p.status,
                PairStatus::NeedsAttention | PairStatus::WaitingForConfirmation
            )
        });
        let errors = count(&|p| p.status == PairStatus::Error);
        if syncing > 0 {
            Overall::Syncing { folders: syncing }
        } else if attention > 0 {
            Overall::NeedsAttention { folders: attention }
        } else if errors > 0 {
            Overall::Errors { folders: errors }
        } else if let Some(reason) = self.waiting_reason() {
            Overall::Waiting(reason)
        } else if pairs.is_empty() {
            Overall::NoFolders
        } else {
            Overall::UpToDate
        }
    }

    /// The latest uploaded or downloaded files, newest first, each file once.
    pub fn recent_files(&self, limit: usize) -> Vec<RecentFile> {
        let names: HashMap<String, String> = self
            .pairs()
            .unwrap_or_default()
            .into_iter()
            .map(|p| (p.id, p.name))
            .collect();
        let mut seen = HashSet::new();
        self.db
            .recent_transfers(limit * 4)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|a| {
                let name = names.get(&a.pair_id)?.clone();
                let path = a.path?;
                seen.insert((a.pair_id.clone(), path.clone()))
                    .then_some(RecentFile {
                        pair_id: a.pair_id,
                        pair_name: name,
                        path,
                        downloaded: a.kind == ActivityKind::Downloaded,
                        time: a.time,
                    })
            })
            .take(limit)
            .collect()
    }

    /// A one-off notice from the shell (an update is ready), shown when notifications are on.
    pub fn announce(&self, title: &str, body: &str) {
        self.notify(NoticeKind::Info, title, body, None);
    }

    /// The user closed the window. The first time, while syncing goes on in the tray, a notification says so.
    pub fn window_closed(&self) {
        let settings = self.settings();
        if !settings.keep_running_when_closed || settings.close_notice_shown {
            return;
        }
        let _ = self.update_settings(|s| s.close_notice_shown = true);
        self.notify(
            NoticeKind::Info,
            "Drive Sync is still syncing",
            "It keeps running in the tray. Quit it from the tray menu.",
            None,
        );
    }

    // ---- Running ----

    /// One run, synchronously, with notifications on status changes. The scheduler calls this; the CLI too.
    pub fn run_pair(
        &self,
        pair_id: &str,
        trigger: Trigger,
        progress: &(dyn Fn(SyncProgress) + Sync),
    ) -> RunResult {
        if !self.auth.is_signed_in() {
            return RunResult::NeedsUser("Not signed in".into());
        }
        let before = self.db.pair(pair_id).ok().flatten();
        let result = self.runner.run(
            pair_id,
            self.settings().effective_device_name(),
            trigger == Trigger::ConfirmDeletes,
            progress,
        );
        tracing::info!("{pair_id}: {trigger:?} run: {result:?}");
        let after = self.db.pair(pair_id).ok().flatten();
        if let (Some(before), Some(after)) = (before, after) {
            self.notify_changes(&before, &after, &result);
        }
        self.prune_activity();
        result
    }

    fn notify_changes(&self, before: &SyncPair, after: &SyncPair, result: &RunResult) {
        let changed = before.status != after.status || before.status_detail != after.status_detail;
        match after.status {
            PairStatus::NeedsAttention | PairStatus::WaitingForConfirmation if changed => {
                self.notify(
                    NoticeKind::NeedsAttention,
                    &format!("{} needs attention", after.name),
                    after.status_detail.as_deref().unwrap_or(""),
                    Some(&after.id),
                );
            }
            PairStatus::Error if changed => {
                self.notify(
                    NoticeKind::Errors,
                    &format!("Some files in {} didn't sync", after.name),
                    "They will be retried on the next sync.",
                    Some(&after.id),
                );
            }
            _ => {}
        }
        if let RunResult::Completed { new_conflicts, .. } = result
            && *new_conflicts > 0
        {
            let pending = self
                .db
                .conflicts(Some(&after.id))
                .map(|c| c.len())
                .unwrap_or(0);
            if pending > 0 {
                self.notify(
                    NoticeKind::Conflicts,
                    &format!("Conflicts in {}", after.name),
                    &format!("{pending} files changed on both sides. Nothing was lost."),
                    Some(&after.id),
                );
            }
        }
    }

    fn prune_activity(&self) {
        let days = i64::from(self.settings().log_retention_days);
        let _ = self.db.prune_activity(now_ms() - days * 24 * 3600 * 1000);
    }

    /// Starts background syncing: scheduler, file watchers and a first catch-up run.
    pub fn start(self: &Arc<Self>) {
        let mut started = self.started.lock().unwrap();
        if *started {
            return;
        }
        *started = true;
        let parallel = self.settings().max_parallel_pairs as usize;
        let scheduler = Scheduler::new(
            Arc::new(AppHost(Arc::downgrade(self))),
            SchedulerConfig {
                parallel,
                ..SchedulerConfig::default()
            },
        );
        scheduler.start();
        let _ = self.scheduler.set(scheduler.clone());
        drop(started);
        self.refresh_watchers();
        scheduler.request_all(Trigger::Startup);
    }

    /// Stops cleanly: running transfers are cancelled (every action is checkpointed, so nothing is lost).
    pub fn stop(&self) {
        self.stopping.store(true, Ordering::SeqCst);
        self.cancel.cancel();
        self.watchers.lock().unwrap().clear();
        if let Some(s) = self.scheduler.get() {
            s.shutdown();
        }
    }

    /// Keeps one watcher per enabled pair.
    pub fn refresh_watchers(&self) {
        if self.scheduler.get().is_none() {
            return;
        }
        let pairs = self.db.pairs().unwrap_or_default();
        let wanted: HashSet<String> = pairs
            .iter()
            .filter(|p| p.enabled)
            .map(|p| p.id.clone())
            .collect();
        self.watch_limited
            .lock()
            .unwrap()
            .retain(|id| wanted.contains(id));
        let mut watchers = self.watchers.lock().unwrap();
        watchers.retain(|id, w| {
            wanted.contains(id)
                && pairs
                    .iter()
                    .any(|p| &p.id == id && Path::new(&p.local_path) == w.root())
        });
        let delay = Duration::from_secs(u64::from(self.settings().change_delay_seconds.max(1)));
        let missing: Vec<&SyncPair> = pairs
            .iter()
            .filter(|p| p.enabled && !watchers.contains_key(&p.id))
            .collect();
        for p in missing {
            let (id, weak) = (p.id.clone(), self.me.clone());
            let (id2, weak2) = (p.id.clone(), self.me.clone());
            let started = PairWatcher::start(
                Path::new(&p.local_path),
                delay,
                move |paths| {
                    if let Some(app) = weak.upgrade() {
                        app.files_changed(&id, paths);
                    }
                },
                move |e: WatchError| {
                    tracing::warn!("watcher for {id2}: {}", e.message);
                    if let Some(app) = weak2.upgrade() {
                        if e.limit_reached {
                            app.watch_limited.lock().unwrap().insert(id2.clone());
                        }
                        app.request(&id2, Trigger::FileChange);
                    }
                },
            );
            match started {
                Ok(w) => {
                    watchers.insert(p.id.clone(), w);
                    self.watch_limited.lock().unwrap().remove(&p.id);
                }
                // Missing folder or watch limit reached: the periodic check still covers it.
                Err(e) => {
                    tracing::warn!("can't watch {}: {}", p.local_path, e.message);
                    let mut limited = self.watch_limited.lock().unwrap();
                    if e.limit_reached {
                        limited.insert(p.id.clone());
                    } else {
                        limited.remove(&p.id);
                    }
                }
            }
        }
    }

    /// The watcher saw these paths change. Syncs unless every one of them is the app's own write.
    pub fn files_changed(&self, pair_id: &str, paths: Vec<PathBuf>) {
        if self.scheduler.get().is_some_and(|s| s.is_running(pair_id)) {
            // The run's own writes land in the base only when each action commits: decide after the run.
            self.pending_changes
                .lock()
                .unwrap()
                .entry(pair_id.to_string())
                .or_default()
                .extend(paths);
            return;
        }
        if self.is_echo(pair_id, &paths) {
            tracing::debug!(
                "{pair_id}: {} changes were the last sync's own",
                paths.len()
            );
            return;
        }
        self.request(pair_id, Trigger::FileChange);
    }

    /// True when every path is as the last sync left it (rule 2's base values), so a run would find nothing
    /// to do: the engine's own downloads, moves and deletes. Anything unknown or unreadable is a real change.
    pub fn is_echo(&self, pair_id: &str, paths: &[PathBuf]) -> bool {
        let Ok(Some(pair)) = self.db.pair(pair_id) else {
            return false;
        };
        if !pair.has_base {
            return false;
        }
        let root = Path::new(&pair.local_path);
        let store = FsLocalStore::new(root, pair.local_volume, CancelFlag::new());
        paths.iter().all(|abs| {
            let Some(rel) = abs
                .strip_prefix(root)
                .ok()
                .and_then(|r| r.to_str())
                .map(|r| r.replace(std::path::MAIN_SEPARATOR, "/"))
                .filter(|r| !r.is_empty())
            else {
                return false;
            };
            let rel = RelPath::of(&rel);
            let (Ok(now), Ok(base)) = (store.stat(&rel), self.db.base_entry(pair_id, &rel)) else {
                return false;
            };
            match (now, base) {
                // Made and gone again before the run (an editor's swap file, say).
                (None, None) => true,
                (Some(n), Some(b)) if n.is_folder && b.is_folder => true,
                (Some(n), Some(b)) => {
                    !n.is_folder
                        && !b.is_folder
                        && n.size == b.local_size
                        && n.last_modified == b.local_last_modified
                }
                _ => false,
            }
        })
    }

    // ---- Sleep and network ----

    /// The computer is about to sleep: start no new run, cancel the running ones (every finished action is
    /// checkpointed) and wait up to `grace` for them to wind down.
    pub fn prepare_for_sleep(&self, grace: Duration) {
        let Some(s) = self.scheduler.get() else {
            return;
        };
        s.hold();
        self.cancel.cancel();
        let end = Instant::now() + grace;
        while !s.running().is_empty() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(50));
        }
        tracing::info!("going to sleep; syncing held");
    }

    /// Back from sleep: allow transfers again and catch up on every folder.
    pub fn woke_up(&self) {
        let Some(s) = self.scheduler.get() else {
            return;
        };
        if self.stopping.load(Ordering::SeqCst) {
            return;
        }
        self.cancel.reset();
        s.release();
        s.request_all(Trigger::Resume);
        tracing::info!("woke up; catching up");
    }

    /// The OS says the network went up or down. Coming back starts a catch-up on every folder (failed runs
    /// included, without waiting for their retry timer).
    pub fn network_changed(&self, online: bool) {
        if !online {
            return;
        }
        if let Some(s) = self.scheduler.get() {
            s.request_all(Trigger::NetworkBack);
        }
    }

    pub fn is_watching(&self, pair_id: &str) -> bool {
        self.watchers.lock().unwrap().contains_key(pair_id)
    }

    /// What the pair's recycle folder holds: files deleted on the other side, kept on this computer.
    pub fn recycled(&self, pair_id: &str) -> StoreResult<FolderSummary> {
        let pair = self
            .db
            .pair(pair_id)?
            .ok_or_else(|| StoreError::io("This folder is no longer synced"))?;
        let recycle = Path::new(&pair.local_path).join(drivesync_core::plan::RECYCLE_FOLDER);
        if !recycle.is_dir() {
            return Ok(FolderSummary {
                complete: true,
                ..FolderSummary::default()
            });
        }
        drivesync_local::summarize(&recycle, 100_000, Duration::from_secs(2))
            .map_err(|e| StoreError::io(format!("The recycle folder can't be read: {e}")))
    }

    /// Linux's limit on watched folders stopped this pair's folder being (fully) watched.
    pub fn watch_limit_reached(&self, pair_id: &str) -> bool {
        self.watch_limited.lock().unwrap().contains(pair_id)
    }

    /// The Files screen: every synced path with its kind and Drive id, plus conflicts and skipped files.
    pub fn files(
        &self,
        pair_id: &str,
    ) -> StoreResult<(Vec<BaseFile>, Vec<StoredConflict>, Vec<StoredSkip>)> {
        Ok((
            self.db.base_files(pair_id)?,
            self.db.conflicts(Some(pair_id))?,
            self.db.skipped(pair_id)?,
        ))
    }
}

impl Drop for App {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}
