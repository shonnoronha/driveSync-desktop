//! Conversions from the service's types to the UI's (drivesync-ipc).

use drivesync_core::{ConflictPolicy, PairSettings, SyncDirection, SyncProgress};
use drivesync_db::{Activity, ActivityKind, PairStatus, Settings, StoredConflict, SyncPair, Theme};
use drivesync_ipc::*;
use drivesync_service::App;

pub fn progress(p: SyncProgress) -> ProgressView {
    match p {
        SyncProgress::Checking => ProgressView {
            done: None,
            total: None,
        },
        SyncProgress::Transferring { done, total } => ProgressView {
            done: Some(done),
            total: Some(total),
        },
    }
}

pub fn direction(d: SyncDirection) -> Direction {
    match d {
        SyncDirection::TwoWay => Direction::TwoWay,
        SyncDirection::UploadOnly => Direction::UploadOnly,
        SyncDirection::DownloadOnly => Direction::DownloadOnly,
    }
}

pub fn policy(p: ConflictPolicy) -> Policy {
    match p {
        ConflictPolicy::KeepBoth => Policy::KeepBoth,
        ConflictPolicy::NewestWins => Policy::NewestWins,
        ConflictPolicy::LocalWins => Policy::LocalWins,
        ConflictPolicy::RemoteWins => Policy::RemoteWins,
        ConflictPolicy::Ask => Policy::Ask,
    }
}

pub fn folder_settings(s: &PairSettings) -> FolderSettings {
    FolderSettings {
        direction: direction(s.direction),
        conflict_policy: policy(s.conflict_policy),
        mirror_deletions: s.mirror_deletions,
    }
}

/// UI settings onto the engine's, keeping the mass-delete guard as it is.
pub fn pair_settings(f: &FolderSettings, base: PairSettings) -> PairSettings {
    PairSettings {
        direction: match f.direction {
            Direction::TwoWay => SyncDirection::TwoWay,
            Direction::UploadOnly => SyncDirection::UploadOnly,
            Direction::DownloadOnly => SyncDirection::DownloadOnly,
        },
        conflict_policy: match f.conflict_policy {
            Policy::KeepBoth => ConflictPolicy::KeepBoth,
            Policy::NewestWins => ConflictPolicy::NewestWins,
            Policy::LocalWins => ConflictPolicy::LocalWins,
            Policy::RemoteWins => ConflictPolicy::RemoteWins,
            Policy::Ask => ConflictPolicy::Ask,
        },
        mirror_deletions: f.mirror_deletions && f.direction != Direction::TwoWay,
        ..base
    }
}

pub fn folder(app: &App, p: &SyncPair, conflicts: &[StoredConflict]) -> FolderView {
    let progress = app.progress(&p.id).map(progress);
    let status = if !p.enabled {
        Status::Paused
    } else if progress.is_some() {
        Status::Syncing
    } else {
        match p.status {
            PairStatus::Idle => Status::Idle,
            PairStatus::NeedsAttention => Status::NeedsAttention,
            PairStatus::WaitingForConfirmation => Status::WaitingForConfirmation,
            PairStatus::Error => Status::Error,
        }
    };
    FolderView {
        id: p.id.clone(),
        name: p.name.clone(),
        local_path: p.local_path.clone(),
        drive_folder_id: p.drive_folder_id.clone(),
        settings: folder_settings(&p.settings),
        enabled: p.enabled,
        status,
        status_detail: p.status_detail.clone(),
        last_sync_at: p.last_sync_at,
        progress,
        private: p.vault_id.is_some(),
        watching: app.is_watching(&p.id),
        watch_limit: app.watch_limit_reached(&p.id).then(|| {
            let current = drivesync_local::inotify_watch_limit();
            let wanted = current.map_or(524_288, |c| (c * 2).max(524_288));
            WatchLimitView {
                current,
                command: format!(
                    "echo fs.inotify.max_user_watches={wanted} | sudo tee /etc/sysctl.d/60-drive-sync.conf && sudo sysctl --system"
                ),
            }
        }),
        pending_conflicts: conflicts
            .iter()
            .filter(|c| {
                c.pair_id == p.id
                    && c.resolution == drivesync_core::plan::ConflictResolution::Pending
            })
            .count(),
    }
}

pub fn settings(s: &Settings) -> SettingsView {
    SettingsView {
        sync_interval_minutes: s.sync_interval_minutes,
        pause_on_metered: s.pause_on_metered,
        metered_supported: drivesync_platform::network::SystemNetwork::is_supported(),
        pause_on_low_battery: s.pause_on_low_battery,
        battery_supported: drivesync_platform::power::SystemPower::is_supported(),
        device_name: s.device_name.clone().unwrap_or_default(),
        device_name_default: drivesync_db::host_name(),
        log_retention_days: s.log_retention_days,
        start_on_login: s.start_on_login,
        keep_running_when_closed: s.keep_running_when_closed,
        notifications: s.notifications,
        check_for_updates: s.check_for_updates,
        theme: match s.theme {
            Theme::System => ThemeChoice::System,
            Theme::Light => ThemeChoice::Light,
            Theme::Dark => ThemeChoice::Dark,
        },
        accent: s.accent,
        pure_black: s.pure_black,
    }
}

pub fn apply_settings(v: &SettingsView, s: &mut Settings) {
    s.sync_interval_minutes = v.sync_interval_minutes.clamp(
        drivesync_db::settings::MIN_INTERVAL_MINUTES,
        drivesync_db::settings::MAX_INTERVAL_MINUTES,
    );
    s.pause_on_metered = v.pause_on_metered;
    s.pause_on_low_battery = v.pause_on_low_battery;
    s.device_name = Some(v.device_name.trim().to_string()).filter(|d| !d.is_empty());
    s.log_retention_days = v.log_retention_days.max(1);
    s.start_on_login = v.start_on_login;
    s.keep_running_when_closed = v.keep_running_when_closed;
    s.notifications = v.notifications;
    s.check_for_updates = v.check_for_updates;
    s.theme = match v.theme {
        ThemeChoice::System => Theme::System,
        ThemeChoice::Light => Theme::Light,
        ThemeChoice::Dark => Theme::Dark,
    };
    s.accent = v.accent;
    s.pure_black = v.pure_black;
}

pub fn activity_kind(k: ActivityKind) -> &'static str {
    match k {
        ActivityKind::Uploaded => "uploaded",
        ActivityKind::Downloaded => "downloaded",
        ActivityKind::Moved => "moved",
        ActivityKind::FolderCreated => "folder_created",
        ActivityKind::TrashedOnDrive => "trashed_on_drive",
        ActivityKind::RecycledLocally => "recycled_locally",
        ActivityKind::Conflict => "conflict",
        ActivityKind::Failed => "failed",
        ActivityKind::Paused => "paused",
        ActivityKind::WaitingForConfirmation => "waiting_for_confirmation",
    }
}

pub fn activity(a: Activity, folder_name: String) -> ActivityView {
    ActivityView {
        id: a.id,
        folder_id: a.pair_id,
        folder_name,
        time: a.time,
        kind: activity_kind(a.kind).into(),
        path: a.path,
        detail: a.detail,
    }
}

fn snake(debug: String) -> String {
    let mut out = String::new();
    for (i, c) in debug.chars().enumerate() {
        if c.is_uppercase() && i > 0 {
            out.push('_');
        }
        out.push(c.to_ascii_lowercase());
    }
    out
}

pub fn conflict(c: StoredConflict, folder_name: String) -> ConflictView {
    ConflictView {
        folder_id: c.pair_id,
        folder_name,
        path: c.path,
        kind: snake(format!("{:?}", c.kind)),
        resolution: snake(format!("{:?}", c.resolution)),
        conflict_copy: c.conflict_copy,
        detected_at: c.detected_at,
    }
}
