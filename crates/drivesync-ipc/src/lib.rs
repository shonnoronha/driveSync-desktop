//! What the desktop shell and its UI say to each other. Plain serde types, compiled for both the native shell and
//! the WebAssembly UI, so a mismatch between the two sides is a compile error.
//!
//! Commands are Tauri `invoke` calls named in [`cmd`]; their arguments are the `*Args` structs (sent as `{ args }`).
//! The shell emits [`EVENT_STATE`] whenever anything the UI shows may have changed, and [`EVENT_PROGRESS`] with a
//! [`ProgressView`] during runs.

use serde::{Deserialize, Serialize};

pub const EVENT_STATE: &str = "state-changed";
pub const EVENT_PROGRESS: &str = "progress";
/// Asks the UI to open a page ("folders", "conflicts", "activity", "settings", or [`folder_page`]).
pub const EVENT_NAVIGATE: &str = "navigate";

/// The page of one folder, for [`EVENT_NAVIGATE`] and [`cmd::TAKE_PAGE`].
pub fn folder_page(id: &str) -> String {
    format!("folder:{id}")
}
/// A folder was dropped on the window: the payload is its path, for "Add folder".
pub const EVENT_ADD_FOLDER: &str = "add-folder";

pub mod cmd {
    pub const GET_STATE: &str = "get_state";
    pub const SIGN_IN: &str = "sign_in";
    pub const CANCEL_SIGN_IN: &str = "cancel_sign_in";
    pub const SIGN_OUT: &str = "sign_out";
    pub const PICK_FOLDER: &str = "pick_folder";
    pub const DRIVE_FOLDERS: &str = "drive_folders";
    pub const ADD_FOLDER: &str = "add_folder";
    pub const FOLDER_DETAIL: &str = "folder_detail";
    pub const SYNC_NOW: &str = "sync_now";
    pub const PAUSE_ALL: &str = "pause_all";
    pub const RESUME_ALL: &str = "resume_all";
    pub const SET_FOLDER_ENABLED: &str = "set_folder_enabled";
    pub const UPDATE_FOLDER: &str = "update_folder";
    pub const REMOVE_FOLDER: &str = "remove_folder";
    pub const FIX_FOLDER: &str = "fix_folder";
    pub const CONFLICTS: &str = "conflicts";
    pub const ANSWER_CONFLICT: &str = "answer_conflict";
    pub const ACTIVITY: &str = "activity";
    pub const UPDATE_SETTINGS: &str = "update_settings";
    pub const REVEAL: &str = "reveal";
    pub const OPEN_IN_DRIVE: &str = "open_in_drive";
    pub const OPEN_URL: &str = "open_url";
    pub const EXPORT_LOGS: &str = "export_logs";
    pub const OPEN_LOGS: &str = "open_logs";
    pub const FOLDER_SUMMARY: &str = "folder_summary";
    /// The page a new window should open on (a notification was clicked while no window was open), once.
    pub const TAKE_PAGE: &str = "take_page";
    pub const STORAGE: &str = "storage";
    /// What a folder's recycle folder holds (`FolderArgs` → `FolderSummaryView`).
    pub const RECYCLED: &str = "recycled";
    /// Asks GitHub for a newer version now → `Option<String>` (the version).
    pub const CHECK_UPDATES: &str = "check_updates";
    /// Downloads, verifies and installs the update, then restarts the app.
    pub const INSTALL_UPDATE: &str = "install_update";
    /// Private folders: a new key's recovery kit (→ `RecoveryKitView`), its check, and restoring a key.
    pub const VAULT_BEGIN: &str = "vault_begin";
    pub const VAULT_CONFIRM: &str = "vault_confirm";
    pub const VAULT_RESTORE: &str = "vault_restore";
    pub const QUIT: &str = "quit";
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Direction {
    #[default]
    TwoWay,
    UploadOnly,
    DownloadOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Policy {
    #[default]
    KeepBoth,
    NewestWins,
    LocalWins,
    RemoteWins,
    Ask,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    Idle,
    Syncing,
    Paused,
    NeedsAttention,
    WaitingForConfirmation,
    Error,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct FolderSettings {
    pub direction: Direction,
    pub conflict_policy: Policy,
    pub mirror_deletions: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FolderView {
    pub id: String,
    pub name: String,
    pub local_path: String,
    pub drive_folder_id: String,
    pub settings: FolderSettings,
    pub enabled: bool,
    pub status: Status,
    pub status_detail: Option<String>,
    pub last_sync_at: Option<i64>,
    pub progress: Option<ProgressView>,
    pub watching: bool,
    /// End-to-end encrypted (docs/PRIVATE-FOLDERS.md).
    pub private: bool,
    /// Linux's limit on watched folders stopped this folder being watched: how to raise it.
    pub watch_limit: Option<WatchLimitView>,
    pub pending_conflicts: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WatchLimitView {
    /// `fs.inotify.max_user_watches` now, when readable.
    pub current: Option<u64>,
    /// A command that raises it for good.
    pub command: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgressView {
    /// `None` while checking both sides.
    pub done: Option<usize>,
    pub total: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProgressEvent {
    pub folder_id: String,
    pub progress: Option<ProgressView>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ThemeChoice {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct SettingsView {
    pub sync_interval_minutes: u32,
    pub pause_on_metered: bool,
    pub metered_supported: bool,
    pub pause_on_low_battery: bool,
    pub battery_supported: bool,
    pub device_name: String,
    pub device_name_default: String,
    pub log_retention_days: u32,
    pub start_on_login: bool,
    pub keep_running_when_closed: bool,
    pub notifications: bool,
    pub check_for_updates: bool,
    pub theme: ThemeChoice,
    pub accent: u32,
    pub pure_black: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct AppState {
    pub signed_in: bool,
    /// False when this build has no Google sign-in client configured.
    pub client_configured: bool,
    pub signing_in: bool,
    pub email: Option<String>,
    pub paused: bool,
    /// When a timed pause ends (ms since the epoch); `None` when not paused or paused until resumed.
    pub paused_until: Option<i64>,
    /// Why background syncs are waiting although not paused ("metered", "low_battery").
    pub waiting: Option<String>,
    /// The desktop's light/dark preference, for the "System" theme where the web view can't see it.
    pub system_dark: Option<bool>,
    /// When every folder is next fully checked (ms since the epoch); `None` while paused.
    pub next_check_at: Option<i64>,
    /// A newer version of the app, found by the last update check.
    pub update: Option<String>,
    /// This computer has the account's private-folder key.
    pub has_private_key: bool,
    pub folders: Vec<FolderView>,
    pub pending_conflicts: usize,
    pub settings: SettingsView,
    pub version: String,
    pub data_folder: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DriveFolderView {
    pub id: String,
    pub name: String,
    pub linked_by: Option<String>,
    pub private: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct AddFolderArgs {
    /// A new private folder (ignored when linking: the linked folder stays what it is).
    #[serde(default)]
    pub private: bool,
    pub local_path: String,
    pub name: Option<String>,
    pub link_folder_id: Option<String>,
    pub settings: FolderSettings,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FolderArgs {
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SyncNowArgs {
    /// `None` syncs every folder.
    pub id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PauseArgs {
    /// `None` until resumed.
    pub minutes: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EnableArgs {
    pub id: String,
    pub enabled: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UpdateFolderArgs {
    pub id: String,
    pub name: String,
    pub settings: FolderSettings,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RemoveFolderArgs {
    pub id: String,
    pub trash_drive_folder: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fix {
    TryAgain,
    /// Re-pick the folder on this computer (moved, renamed, other drive). Merge only next run.
    ChooseFolderAgain,
    RecreateDriveFolder,
    ConfirmDeletes,
    RestoreInsteadOfDeleting,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FixArgs {
    pub id: String,
    pub fix: Fix,
    /// For `ChooseFolderAgain`.
    pub path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FileRow {
    pub path: String,
    pub is_folder: bool,
    /// "synced", "conflict", "skipped".
    pub state: String,
    pub note: Option<String>,
    /// Its page in Google Drive, once synced.
    pub drive_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActivityView {
    pub id: i64,
    pub folder_id: String,
    pub folder_name: String,
    pub time: i64,
    /// "uploaded", "downloaded", "moved", "folder_created", "trashed_on_drive", "recycled_locally", "conflict",
    /// "failed", "paused", "waiting_for_confirmation".
    pub kind: String,
    pub path: Option<String>,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FolderDetail {
    pub folder: FolderView,
    pub activity: Vec<ActivityView>,
    pub files: Vec<FileRow>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ConflictView {
    pub folder_id: String,
    pub folder_name: String,
    pub path: String,
    /// "both_modified", "both_new", "local_modified_remote_deleted", "local_deleted_remote_modified",
    /// "destination_modified", "duplicate_remote_name", "type_mismatch".
    pub kind: String,
    /// "kept_both", "local_won", "remote_won", "kept_modified", "pending".
    pub resolution: String,
    pub conflict_copy: Option<String>,
    pub detected_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    KeepLocal,
    KeepDrive,
    KeepBoth,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnswerArgs {
    pub folder_id: String,
    pub path: String,
    pub answer: Answer,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActivityArgs {
    pub folder_id: Option<String>,
    pub limit: usize,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RevealArgs {
    pub id: String,
    /// Relative path inside the folder; `None` for the folder itself.
    pub path: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UrlArgs {
    pub url: String,
}

/// A new key's 24 words and the positions (0-based) to ask back.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RecoveryKitView {
    pub words: Vec<String>,
    pub quiz: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VaultConfirmArgs {
    pub answers: Vec<(usize, String)>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VaultRestoreArgs {
    pub phrase: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PathArgs {
    pub path: String,
}

/// What a folder holds, shown in "Add folder" before it is added.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderSummaryView {
    pub files: u64,
    pub folders: u64,
    pub bytes: u64,
    /// False when counting stopped early: the folder holds more.
    pub complete: bool,
}

/// The Google account's storage (shared by Drive, Gmail and Photos).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct StorageView {
    pub used: u64,
    /// `None` for unlimited storage.
    pub limit: Option<u64>,
    /// Bytes in Drive's trash.
    pub trash: u64,
}

impl StorageView {
    /// Used share of the limit, 0.0 to 1.0 (0.0 when unlimited).
    pub fn fraction(&self) -> f64 {
        match self.limit {
            Some(limit) if limit > 0 => (self.used as f64 / limit as f64).min(1.0),
            _ => 0.0,
        }
    }

    /// 95 % or more used: syncing stops soon.
    pub fn nearly_full(&self) -> bool {
        self.fraction() >= 0.95
    }
}

pub const DRIVE_TRASH_URL: &str = "https://drive.google.com/drive/trash";
pub const MANAGE_STORAGE_URL: &str = "https://one.google.com/storage";

/// "1.4 GB", "820 KB", "12 bytes" (decimal units, like file managers on Linux).
pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["KB", "MB", "GB", "TB", "PB"];
    if bytes < 1000 {
        return if bytes == 1 {
            "1 byte".into()
        } else {
            format!("{bytes} bytes")
        };
    }
    let mut value = bytes as f64;
    let mut unit = 0;
    value /= 1000.0;
    while value >= 999.95 && unit < UNITS.len() - 1 {
        value /= 1000.0;
        unit += 1;
    }
    if value < 10.0 {
        format!("{value:.1} {}", UNITS[unit])
    } else {
        format!("{value:.0} {}", UNITS[unit])
    }
}

/// "1,234": thousands separated, for counts.
pub fn format_count(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportLogsArgs {
    /// Replace file and folder names too (locations and the account are always replaced).
    pub hide_names: bool,
}

/// The accents offered in Settings (the phone's eight seed colors).
pub const ACCENTS: [(u32, &str); 8] = [
    (0x3D7BF7, "Blue"),
    (0x14A3A3, "Teal"),
    (0x2E9E5B, "Green"),
    (0xE0A100, "Yellow"),
    (0xF2741F, "Orange"),
    (0xE5484D, "Red"),
    (0xE5579C, "Pink"),
    (0x8A5CF6, "Purple"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_counts_read_like_a_file_manager() {
        assert_eq!(format_size(0), "0 bytes");
        assert_eq!(format_size(1), "1 byte");
        assert_eq!(format_size(999), "999 bytes");
        assert_eq!(format_size(1_000), "1.0 KB");
        assert_eq!(format_size(1_440_000), "1.4 MB");
        assert_eq!(format_size(12_300_000_000), "12 GB");
        assert_eq!(format_size(999_960), "1.0 MB");
        assert_eq!(format_count(0), "0");
        assert_eq!(format_count(999), "999");
        assert_eq!(format_count(1_234), "1,234");
        assert_eq!(format_count(1_234_567), "1,234,567");
    }

    #[test]
    fn storage_is_nearly_full_from_95_percent_and_never_when_unlimited() {
        let at = |used, limit| StorageView {
            used,
            limit,
            trash: 0,
        };
        assert!(!at(94, Some(100)).nearly_full());
        assert!(at(95, Some(100)).nearly_full());
        assert!(at(200, Some(100)).nearly_full());
        assert!(!at(u64::MAX, None).nearly_full());
        assert_eq!(at(5, Some(0)).fraction(), 0.0);
    }
}
