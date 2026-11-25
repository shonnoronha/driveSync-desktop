//! App settings in a TOML file, written atomically, and the app's folders per OS.

use std::path::{Path, PathBuf};

use drivesync_core::{StoreError, StoreResult};
use serde::{Deserialize, Serialize};

pub const MIN_INTERVAL_MINUTES: u32 = 5;
pub const MAX_INTERVAL_MINUTES: u32 = 24 * 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// The signed-in Google account (shown in Settings; the token itself is in the keyring).
    pub account_email: Option<String>,
    pub account_id: Option<String>,
    /// The "Drive Sync" root folder id, once known.
    pub root_folder_id: Option<String>,
    /// How often every folder is fully checked on both sides (the safety net behind the file watcher).
    pub sync_interval_minutes: u32,
    pub pause_on_metered: bool,
    /// Background syncs wait while the battery is low and not charging ("Sync now" still runs).
    pub pause_on_low_battery: bool,
    /// Used in conflict-copy names; default: this computer's host name.
    pub device_name: Option<String>,
    pub log_retention_days: u32,
    pub start_on_login: bool,
    pub keep_running_when_closed: bool,
    pub notifications: bool,
    pub check_for_updates: bool,
    pub theme: Theme,
    /// Accent color as 0xRRGGBB.
    pub accent: u32,
    pub pure_black: bool,
    pub max_parallel_pairs: u32,
    /// Seconds of quiet after a file change before syncing.
    pub change_delay_seconds: u32,
    /// The "still syncing in the tray" notice was shown once, the first time the window closed.
    pub close_notice_shown: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            account_email: None,
            account_id: None,
            root_folder_id: None,
            sync_interval_minutes: 15,
            pause_on_metered: false,
            pause_on_low_battery: true,
            device_name: None,
            log_retention_days: 30,
            start_on_login: true,
            keep_running_when_closed: true,
            notifications: true,
            check_for_updates: true,
            theme: Theme::System,
            accent: 0x3D7BF7,
            pure_black: false,
            max_parallel_pairs: 2,
            change_delay_seconds: 3,
            close_notice_shown: false,
        }
    }
}

impl Settings {
    pub fn load(path: &Path) -> Settings {
        let mut s: Settings = std::fs::read_to_string(path)
            .ok()
            .and_then(|t| toml::from_str(&t).ok())
            .unwrap_or_default();
        s.sync_interval_minutes = s
            .sync_interval_minutes
            .clamp(MIN_INTERVAL_MINUTES, MAX_INTERVAL_MINUTES);
        s.log_retention_days = s.log_retention_days.max(1);
        s.max_parallel_pairs = s.max_parallel_pairs.clamp(1, 4);
        s
    }

    /// Written to a temp file and renamed, so a crash never leaves half a settings file.
    pub fn save(&self, path: &Path) -> StoreResult<()> {
        let text = toml::to_string_pretty(self).map_err(|e| StoreError::io(e.to_string()))?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| StoreError::io(e.to_string()))?;
        }
        let temp = path.with_extension("toml.tmp");
        std::fs::write(&temp, text)
            .map_err(|e| StoreError::io(format!("can't write settings: {e}")))?;
        std::fs::rename(&temp, path)
            .map_err(|e| StoreError::io(format!("can't write settings: {e}")))
    }

    pub fn effective_device_name(&self) -> String {
        self.device_name
            .clone()
            .filter(|d| !d.trim().is_empty())
            .unwrap_or_else(host_name)
    }
}

pub fn host_name() -> String {
    std::fs::read_to_string("/etc/hostname")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("COMPUTERNAME").ok())
        .or_else(|| std::env::var("HOSTNAME").ok())
        .unwrap_or_else(|| "Computer".into())
}

/// Where everything lives: XDG folders on Linux, `%APPDATA%`/`%LOCALAPPDATA%` on Windows, `~/Library` on macOS.
/// `DRIVESYNC_HOME` puts everything under one folder (tests, portable use).
#[derive(Debug, Clone)]
pub struct AppDirs {
    pub data: PathBuf,
    pub config: PathBuf,
    pub logs: PathBuf,
    pub cache: PathBuf,
}

impl AppDirs {
    pub fn resolve() -> AppDirs {
        if let Ok(home) = std::env::var("DRIVESYNC_HOME") {
            return Self::under(Path::new(&home));
        }
        match directories::ProjectDirs::from("io.github", "drivesync", "drive-sync") {
            Some(d) => AppDirs {
                data: d.data_local_dir().to_path_buf(),
                config: d.config_dir().to_path_buf(),
                logs: d
                    .state_dir()
                    .map(|s| s.join("logs"))
                    .unwrap_or_else(|| d.data_local_dir().join("logs")),
                cache: d.cache_dir().to_path_buf(),
            },
            None => Self::under(&std::env::temp_dir().join("drive-sync")),
        }
    }

    /// The user's Downloads folder, where exports are offered first.
    pub fn downloads() -> Option<PathBuf> {
        directories::UserDirs::new().and_then(|u| u.download_dir().map(Path::to_path_buf))
    }

    pub fn under(root: &Path) -> AppDirs {
        AppDirs {
            data: root.join("data"),
            config: root.join("config"),
            logs: root.join("logs"),
            cache: root.join("cache"),
        }
    }

    pub fn database(&self) -> PathBuf {
        self.data.join("drivesync.db")
    }

    pub fn settings(&self) -> PathBuf {
        self.config.join("settings.toml")
    }

    pub fn create_all(&self) -> StoreResult<()> {
        for d in [&self.data, &self.config, &self.logs, &self.cache] {
            std::fs::create_dir_all(d)
                .map_err(|e| StoreError::io(format!("can't create {}: {e}", d.display())))?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o700));
            }
        }
        Ok(())
    }
}
