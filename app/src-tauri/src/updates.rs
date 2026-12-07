//! Updates from GitHub releases. The app asks the latest published release's `latest.json` whether a newer
//! version exists; every package in it is signed with the project's release key, and the updater installs
//! nothing whose signature doesn't match the public key built into the app (`tauri.conf.json`).
//!
//! Checks happen a minute after start and then every six hours, only while "Check for updates" is on, and
//! never in debug builds. Installing asks for the administrator password (deb, rpm) or replaces the AppImage,
//! then restarts the app.

use std::time::Duration;

use drivesync_ipc::EVENT_STATE;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_updater::UpdaterExt;

use crate::commands::Shell;

/// Starts the background checks.
pub fn start(handle: AppHandle) {
    if cfg!(debug_assertions) {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("update-check".into())
        .spawn(move || {
            std::thread::sleep(Duration::from_secs(60));
            loop {
                let wanted = handle
                    .try_state::<Shell>()
                    .is_some_and(|s| s.app.settings().check_for_updates);
                if wanted && let Err(e) = check(&handle) {
                    tracing::info!("update check: {e}");
                }
                std::thread::sleep(Duration::from_secs(6 * 3600));
            }
        });
    if let Err(e) = spawned {
        tracing::warn!("update check: {e}");
    }
}

/// Asks the latest release. Returns the newer version, or `None` when this one is current.
pub fn check(handle: &AppHandle) -> Result<Option<String>, String> {
    let updater = handle.updater().map_err(|e| e.to_string())?;
    let found = tauri::async_runtime::block_on(updater.check())
        .map_err(|e| format!("can't check for updates: {e}"))?
        .map(|u| u.version);
    let Some(shell) = handle.try_state::<Shell>() else {
        return Ok(found);
    };
    let mut available = shell.update.lock().unwrap();
    if *available != found {
        if let Some(version) = &found {
            shell.app.announce(
                "A Drive Sync update is ready",
                &format!("Version {version} can be installed from the tray menu or Settings."),
            );
        }
        *available = found.clone();
        drop(available);
        let _ = handle.emit(EVENT_STATE, ());
        crate::tray::refresh(handle);
    }
    Ok(found)
}

/// Downloads the update, checks its signature, installs it and restarts the app.
pub fn install(handle: &AppHandle) -> Result<(), String> {
    let updater = handle.updater().map_err(|e| e.to_string())?;
    let update = tauri::async_runtime::block_on(updater.check())
        .map_err(|e| format!("can't check for updates: {e}"))?
        .ok_or("Drive Sync is already up to date")?;
    tracing::info!("installing version {}", update.version);
    // Syncing goes on while it downloads; the restart stops it cleanly (finished actions are checkpointed).
    tauri::async_runtime::block_on(update.download_and_install(|_, _| {}, || {}))
        .map_err(|e| format!("the update couldn't be installed: {e}"))?;
    handle.restart();
}
