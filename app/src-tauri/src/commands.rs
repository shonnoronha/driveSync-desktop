//! The commands the UI may call. Anything that can block (network, keyring, file system walks) runs on a
//! blocking thread so the window stays responsive.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use drivesync_core::{CancelFlag, ConflictPolicy, PairSettings};
use drivesync_ipc::*;
use drivesync_service::{AddPair, App, WaitReason};
use tauri::{AppHandle, Emitter, State};
use tauri_plugin_autostart::ManagerExt;
use tauri_plugin_dialog::DialogExt;

use crate::views;

pub struct Shell {
    pub app: Arc<App>,
    pub sign_in: Mutex<Option<CancelFlag>>,
    /// The desktop's light/dark preference, kept current by the appearance watcher.
    pub system_dark: Mutex<Option<bool>>,
    /// The page a window that is still loading should open on.
    pub pending_page: Mutex<Option<String>>,
    /// A newer version found by the last update check.
    pub update: Mutex<Option<String>>,
}

type Res<T> = Result<T, String>;

async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Res<T> + Send + 'static) -> Res<T> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| e.to_string())?
}

fn folder_names(app: &App) -> HashMap<String, String> {
    app.pairs()
        .unwrap_or_default()
        .into_iter()
        .map(|p| (p.id, p.name))
        .collect()
}

pub fn state(shell: &Shell) -> AppState {
    let app = &shell.app;
    let settings = app.settings();
    let conflicts = app.db.conflicts(None).unwrap_or_default();
    let folders: Vec<FolderView> = app
        .pairs()
        .unwrap_or_default()
        .iter()
        .map(|p| views::folder(app, p, &conflicts))
        .collect();
    AppState {
        signed_in: app.is_signed_in(),
        client_configured: app.auth.config().is_configured(),
        signing_in: shell.sign_in.lock().unwrap().is_some(),
        email: settings.account_email.clone(),
        paused: app.is_paused(),
        paused_until: app
            .paused_until()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as i64),
        waiting: app.waiting_reason().map(|r| {
            match r {
                WaitReason::Metered => "metered",
                WaitReason::LowBattery => "low_battery",
            }
            .to_string()
        }),
        system_dark: *shell.system_dark.lock().unwrap(),
        update: shell.update.lock().unwrap().clone(),
        has_private_key: app.vault_id().is_some(),
        next_check_at: app
            .next_check()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as i64),
        pending_conflicts: folders.iter().map(|f| f.pending_conflicts).sum(),
        folders,
        settings: views::settings(&settings),
        version: env!("CARGO_PKG_VERSION").into(),
        data_folder: app.dirs.data.display().to_string(),
    }
}

#[tauri::command]
pub fn get_state(shell: State<'_, Shell>) -> AppState {
    state(&shell)
}

#[tauri::command]
pub async fn sign_in(handle: AppHandle, shell: State<'_, Shell>) -> Res<()> {
    let cancel = CancelFlag::new();
    *shell.sign_in.lock().unwrap() = Some(cancel.clone());
    let _ = handle.emit(EVENT_STATE, ());
    let app = shell.app.clone();
    let result = blocking(move || {
        app.sign_in(
            |url| {
                drivesync_platform::open_url(url).map_err(|e| {
                    drivesync_core::StoreError::io(format!("can't open the browser: {e}"))
                })
            },
            &cancel,
        )
        .map(|_| ())
        .map_err(|e| e.message)
    })
    .await;
    *shell.sign_in.lock().unwrap() = None;
    let _ = handle.emit(EVENT_STATE, ());
    if result.is_ok() {
        shell.app.sync_all();
    }
    result
}

#[tauri::command]
pub fn cancel_sign_in(shell: State<'_, Shell>) {
    if let Some(c) = shell.sign_in.lock().unwrap().take() {
        c.cancel();
    }
}

#[tauri::command]
pub async fn sign_out(shell: State<'_, Shell>) -> Res<()> {
    let app = shell.app.clone();
    blocking(move || app.sign_out().map_err(|e| e.message)).await
}

#[tauri::command]
pub async fn pick_folder(handle: AppHandle) -> Res<Option<String>> {
    blocking(move || {
        let picked = handle
            .dialog()
            .file()
            .set_title("Choose a folder to sync")
            .blocking_pick_folder();
        Ok(picked
            .and_then(|p| p.into_path().ok())
            .map(|p| p.display().to_string()))
    })
    .await
}

#[tauri::command]
pub async fn drive_folders(shell: State<'_, Shell>) -> Res<Vec<DriveFolderView>> {
    let app = shell.app.clone();
    blocking(move || {
        Ok(app
            .drive_folders()
            .map_err(|e| e.message)?
            .into_iter()
            .map(|c| DriveFolderView {
                id: c.folder.folder_id,
                name: c.folder.name,
                linked_by: c.linked_by,
                private: c.folder.vault_id.is_some(),
            })
            .collect())
    })
    .await
}

#[tauri::command]
pub async fn add_folder(shell: State<'_, Shell>, args: AddFolderArgs) -> Res<FolderView> {
    let app = shell.app.clone();
    blocking(move || {
        let pair = app
            .add_pair(AddPair {
                private: args.private,
                local_path: PathBuf::from(&args.local_path),
                name: args.name,
                link_folder_id: args.link_folder_id,
                settings: views::pair_settings(&args.settings, PairSettings::default()),
            })
            .map_err(|e| e.message)?;
        Ok(views::folder(&app, &pair, &[]))
    })
    .await
}

#[tauri::command]
pub fn folder_detail(shell: State<'_, Shell>, args: FolderArgs) -> Res<FolderDetail> {
    let app = &shell.app;
    let pair = app
        .db
        .pair(&args.id)
        .map_err(|e| e.message)?
        .ok_or("This folder is no longer synced")?;
    let (paths, conflicts, skipped) = app.files(&args.id).map_err(|e| e.message)?;
    let conflict_paths: HashMap<String, &drivesync_db::StoredConflict> =
        conflicts.iter().map(|c| (c.path.clone(), c)).collect();
    let mut files: Vec<FileRow> = paths
        .into_iter()
        .map(|f| {
            let (path, is_folder) = (f.path, f.is_folder);
            let conflict = conflict_paths.get(&path);
            FileRow {
                state: if conflict.is_some() {
                    "conflict"
                } else {
                    "synced"
                }
                .into(),
                note: conflict.map(|c| {
                    drivesync_db::describe_conflict(&drivesync_core::plan::Conflict {
                        path: drivesync_core::RelPath::of(&c.path),
                        kind: c.kind,
                        resolution: c.resolution,
                        conflict_copy: c.conflict_copy.as_deref().map(drivesync_core::RelPath::of),
                    })
                }),
                drive_url: f.remote_file_id.as_deref().map(|id| {
                    if is_folder {
                        drivesync_platform::drive_folder_url(id)
                    } else {
                        drivesync_platform::drive_file_url(id)
                    }
                }),
                path,
                is_folder,
            }
        })
        .collect();
    for s in skipped {
        let note = match s.reason {
            drivesync_core::plan::SkipReason::GoogleNative => {
                "Google Docs, Sheets and Slides stay in Drive"
            }
            drivesync_core::plan::SkipReason::DuplicateRemoteName => {
                "Another file with this name in Drive was left alone"
            }
        };
        files.push(FileRow {
            path: s.path,
            is_folder: false,
            state: "skipped".into(),
            note: Some(note.into()),
            drive_url: None,
        });
    }
    files.sort_by_cached_key(|f| f.path.to_lowercase());
    let activity = app
        .db
        .activity(Some(&args.id), 50)
        .map_err(|e| e.message)?
        .into_iter()
        .map(|a| views::activity(a, pair.name.clone()))
        .collect();
    Ok(FolderDetail {
        folder: views::folder(app, &pair, &conflicts),
        activity,
        files,
    })
}

#[tauri::command]
pub fn sync_now(shell: State<'_, Shell>, args: SyncNowArgs) {
    match args.id {
        Some(id) => shell.app.sync_now(&id),
        None => shell.app.sync_all(),
    }
}

#[tauri::command]
pub fn pause_all(handle: AppHandle, shell: State<'_, Shell>, args: PauseArgs) {
    shell
        .app
        .pause_all(args.minutes.map(|m| Duration::from_secs(u64::from(m) * 60)));
    let _ = handle.emit(EVENT_STATE, ());
}

#[tauri::command]
pub fn resume_all(handle: AppHandle, shell: State<'_, Shell>) {
    shell.app.resume_all();
    let _ = handle.emit(EVENT_STATE, ());
}

#[tauri::command]
pub fn set_folder_enabled(shell: State<'_, Shell>, args: EnableArgs) -> Res<()> {
    shell
        .app
        .set_pair_enabled(&args.id, args.enabled)
        .map_err(|e| e.message)
}

#[tauri::command]
pub fn update_folder(shell: State<'_, Shell>, args: UpdateFolderArgs) -> Res<()> {
    let current = shell
        .app
        .db
        .pair(&args.id)
        .map_err(|e| e.message)?
        .ok_or("This folder is no longer synced")?;
    let name = if args.name.trim().is_empty() {
        current.name.clone()
    } else {
        args.name.trim().to_string()
    };
    shell
        .app
        .update_pair(
            &args.id,
            &name,
            views::pair_settings(&args.settings, current.settings),
        )
        .map_err(|e| e.message)
}

#[tauri::command]
pub async fn remove_folder(shell: State<'_, Shell>, args: RemoveFolderArgs) -> Res<()> {
    let app = shell.app.clone();
    blocking(move || {
        app.remove_pair(&args.id, args.trash_drive_folder)
            .map_err(|e| e.message)
    })
    .await
}

#[tauri::command]
pub async fn fix_folder(shell: State<'_, Shell>, args: FixArgs) -> Res<()> {
    let app = shell.app.clone();
    blocking(move || {
        let r = match args.fix {
            Fix::TryAgain => {
                app.sync_now(&args.id);
                Ok(())
            }
            Fix::ChooseFolderAgain => {
                let path = args.path.ok_or("Choose the folder first")?;
                app.relink_local(&args.id, std::path::Path::new(&path))
            }
            Fix::RecreateDriveFolder => app.recreate_drive_folder(&args.id),
            Fix::ConfirmDeletes => {
                app.confirm_deletes(&args.id);
                Ok(())
            }
            Fix::RestoreInsteadOfDeleting => app.restore_instead_of_deleting(&args.id),
        };
        r.map_err(|e| e.message)
    })
    .await
}

#[tauri::command]
pub fn conflicts(shell: State<'_, Shell>) -> Res<Vec<ConflictView>> {
    let names = folder_names(&shell.app);
    Ok(shell
        .app
        .db
        .conflicts(None)
        .map_err(|e| e.message)?
        .into_iter()
        .map(|c| {
            let name = names.get(&c.pair_id).cloned().unwrap_or_default();
            views::conflict(c, name)
        })
        .collect())
}

#[tauri::command]
pub fn answer_conflict(shell: State<'_, Shell>, args: AnswerArgs) -> Res<()> {
    let policy = match args.answer {
        Answer::KeepLocal => ConflictPolicy::LocalWins,
        Answer::KeepDrive => ConflictPolicy::RemoteWins,
        Answer::KeepBoth => ConflictPolicy::KeepBoth,
    };
    shell
        .app
        .answer_conflict(&args.folder_id, &args.path, policy)
        .map_err(|e| e.message)
}

#[tauri::command]
pub fn activity(shell: State<'_, Shell>, args: ActivityArgs) -> Res<Vec<ActivityView>> {
    let names = folder_names(&shell.app);
    Ok(shell
        .app
        .db
        .activity(args.folder_id.as_deref(), args.limit.clamp(1, 1000))
        .map_err(|e| e.message)?
        .into_iter()
        .map(|a| {
            let name = names.get(&a.pair_id).cloned().unwrap_or_default();
            views::activity(a, name)
        })
        .collect())
}

#[tauri::command]
pub fn update_settings(handle: AppHandle, shell: State<'_, Shell>, args: SettingsView) -> Res<()> {
    let before = shell.app.settings();
    let after = shell
        .app
        .update_settings(|s| views::apply_settings(&args, s))
        .map_err(|e| e.message)?;
    if before.start_on_login != after.start_on_login {
        crate::apply_autostart(&handle, after.start_on_login);
    }
    let _ = handle.emit(EVENT_STATE, ());
    Ok(())
}

#[tauri::command]
pub fn reveal(shell: State<'_, Shell>, args: RevealArgs) -> Res<()> {
    let pair = shell
        .app
        .db
        .pair(&args.id)
        .map_err(|e| e.message)?
        .ok_or("This folder is no longer synced")?;
    let mut path = PathBuf::from(&pair.local_path);
    if let Some(rel) = args.path {
        // Only paths inside the folder.
        if rel
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
        {
            return Err("Not a path inside this folder".into());
        }
        path.extend(rel.split('/'));
    }
    drivesync_platform::reveal(&path).map_err(|e| e.to_string())
}

/// How many files and how much data a folder holds, for "Add folder". Stops after 3 seconds or 200,000 items.
#[tauri::command]
pub async fn folder_summary(args: PathArgs) -> Res<FolderSummaryView> {
    blocking(move || {
        let s = drivesync_local::summarize(
            std::path::Path::new(&args.path),
            200_000,
            Duration::from_secs(3),
        )
        .map_err(|e| format!("The folder can't be read: {e}"))?;
        Ok(FolderSummaryView {
            files: s.files,
            folders: s.folders,
            bytes: s.bytes,
            complete: s.complete,
        })
    })
    .await
}

#[tauri::command]
pub fn open_in_drive(shell: State<'_, Shell>, args: FolderArgs) -> Res<()> {
    let pair = shell
        .app
        .db
        .pair(&args.id)
        .map_err(|e| e.message)?
        .ok_or("This folder is no longer synced")?;
    drivesync_platform::open_url(&drivesync_platform::drive_folder_url(&pair.drive_folder_id))
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn open_url(args: UrlArgs) -> Res<()> {
    if !args.url.starts_with("https://") {
        return Err("Only web links can be opened".into());
    }
    drivesync_platform::open_url(&args.url).map_err(|e| e.to_string())
}

/// Asks where to save the export, writes it and shows it in the file manager. `None` when the user cancelled.
#[tauri::command]
pub async fn export_logs(
    handle: AppHandle,
    shell: State<'_, Shell>,
    args: ExportLogsArgs,
) -> Res<Option<String>> {
    let app = shell.app.clone();
    blocking(move || {
        let mut dialog = handle
            .dialog()
            .file()
            .set_title("Export logs")
            .set_file_name(drivesync_service::diagnostics::default_export_name())
            .add_filter("Zip archive", &["zip"]);
        if let Some(downloads) = drivesync_db::AppDirs::downloads() {
            dialog = dialog.set_directory(downloads);
        }
        let Some(dest) = dialog.blocking_save_file().and_then(|p| p.into_path().ok()) else {
            return Ok(None);
        };
        app.export_diagnostics(&dest, args.hide_names)
            .map_err(|e| e.message)?;
        let _ = drivesync_platform::reveal(&dest);
        Ok(Some(dest.display().to_string()))
    })
    .await
}

/// The Google account's storage, asked of Drive at most every 5 minutes.
#[tauri::command]
pub async fn storage(shell: State<'_, Shell>) -> Res<StorageView> {
    let app = shell.app.clone();
    blocking(move || {
        let q = app
            .storage(Duration::from_secs(300))
            .map_err(|e| e.message)?;
        Ok(StorageView {
            used: q.usage,
            limit: q.limit,
            trash: q.usage_in_drive_trash,
        })
    })
    .await
}

/// What a folder's recycle folder holds.
#[tauri::command]
pub async fn recycled(shell: State<'_, Shell>, args: FolderArgs) -> Res<FolderSummaryView> {
    let app = shell.app.clone();
    blocking(move || {
        let s = app.recycled(&args.id).map_err(|e| e.message)?;
        Ok(FolderSummaryView {
            files: s.files,
            folders: s.folders,
            bytes: s.bytes,
            complete: s.complete,
        })
    })
    .await
}

/// "Check now" in Settings: the newer version, or `None` when up to date.
#[tauri::command]
pub async fn check_updates(handle: AppHandle) -> Res<Option<String>> {
    blocking(move || crate::updates::check(&handle)).await
}

/// "Install and restart": returns only on failure (success restarts the app).
#[tauri::command]
pub async fn install_update(handle: AppHandle) -> Res<()> {
    blocking(move || crate::updates::install(&handle)).await
}

/// "Make a private folder" without a key yet: a new key's 24 words and the 3 positions to ask back.
#[tauri::command]
pub fn vault_begin(shell: State<'_, Shell>) -> Res<RecoveryKitView> {
    let (words, quiz) = shell.app.begin_vault().map_err(|e| e.message)?;
    Ok(RecoveryKitView { words, quiz })
}

/// The recovery-kit check; on success the key is kept in the keyring.
#[tauri::command]
pub fn vault_confirm(
    handle: AppHandle,
    shell: State<'_, Shell>,
    args: VaultConfirmArgs,
) -> Res<()> {
    shell
        .app
        .confirm_vault(&args.answers)
        .map_err(|e| e.message)?;
    let _ = handle.emit(EVENT_STATE, ());
    Ok(())
}

/// Another computer: the 24 words bring the key back.
#[tauri::command]
pub async fn vault_restore(
    handle: AppHandle,
    shell: State<'_, Shell>,
    args: VaultRestoreArgs,
) -> Res<()> {
    let app = shell.app.clone();
    blocking(move || app.restore_vault(&args.phrase).map_err(|e| e.message)).await?;
    let _ = handle.emit(EVENT_STATE, ());
    Ok(())
}

#[tauri::command]
pub fn take_page(shell: State<'_, Shell>) -> Option<String> {
    shell.pending_page.lock().unwrap().take()
}

#[tauri::command]
pub fn open_logs(shell: State<'_, Shell>) -> Res<()> {
    drivesync_platform::reveal(&shell.app.dirs.logs).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn quit(handle: AppHandle) {
    handle.exit(0);
}

/// Keeps the OS login item in line with the setting.
pub fn sync_autostart(handle: &AppHandle, wanted: bool) {
    let manager = handle.autolaunch();
    let enabled = manager.is_enabled().unwrap_or(false);
    let result = match (wanted, enabled) {
        (true, false) => manager.enable(),
        (false, true) => manager.disable(),
        _ => Ok(()),
    };
    if let Err(e) = result {
        tracing::warn!("start on login: {e}");
    }
}
