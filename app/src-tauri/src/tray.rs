//! The tray icon (StatusNotifierItem via Ayatana AppIndicator on Linux) and its menu.

use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Manager};

use crate::commands::Shell;

const TRAY_ID: &str = "main";

fn status_line(handle: &AppHandle) -> (String, bool) {
    let Some(shell) = handle.try_state::<Shell>() else {
        return ("Drive Sync".into(), false);
    };
    let app = &shell.app;
    if !app.is_signed_in() {
        return ("Not signed in".into(), false);
    }
    let paused = app.is_paused();
    let pairs = app.pairs().unwrap_or_default();
    let syncing = pairs.iter().filter(|p| app.is_syncing(&p.id)).count();
    let attention = pairs
        .iter()
        .filter(|p| {
            matches!(
                p.status,
                drivesync_db::PairStatus::NeedsAttention
                    | drivesync_db::PairStatus::WaitingForConfirmation
            )
        })
        .count();
    let line = if paused {
        "Syncing is paused".to_string()
    } else if syncing > 0 {
        format!("Syncing {syncing} of {} folders…", pairs.len())
    } else if attention > 0 {
        format!("{attention} folders need attention")
    } else if pairs.is_empty() {
        "No folders yet".to_string()
    } else {
        "Up to date".to_string()
    };
    (line, paused)
}

fn build_menu(handle: &AppHandle) -> tauri::Result<Menu<tauri::Wry>> {
    let (line, paused) = status_line(handle);
    let status = MenuItem::with_id(handle, "status", line, false, None::<&str>)?;
    let sync = MenuItem::with_id(handle, "sync", "Sync now", true, None::<&str>)?;
    let pause = if paused {
        MenuItem::with_id(handle, "resume", "Resume syncing", true, None::<&str>)?
    } else {
        MenuItem::with_id(handle, "pause", "Pause for 1 hour", true, None::<&str>)?
    };
    let open = MenuItem::with_id(handle, "open", "Open Drive Sync", true, None::<&str>)?;
    let drive = MenuItem::with_id(handle, "drive", "Open Google Drive", true, None::<&str>)?;
    let quit = MenuItem::with_id(handle, "quit", "Quit", true, None::<&str>)?;
    let sep = || PredefinedMenuItem::separator(handle);
    Menu::with_items(
        handle,
        &[
            &status,
            &sep()?,
            &sync,
            &pause,
            &sep()?,
            &open,
            &drive,
            &sep()?,
            &quit,
        ],
    )
}

pub fn create(handle: &AppHandle) -> tauri::Result<()> {
    let icon = tauri::image::Image::from_bytes(include_bytes!("../icons/tray.png"))?;
    TrayIconBuilder::with_id(TRAY_ID)
        .icon(icon)
        .tooltip("Drive Sync")
        .menu(&build_menu(handle)?)
        .show_menu_on_left_click(true)
        .on_menu_event(|handle, event| {
            let shell = handle.state::<Shell>();
            match event.id().as_ref() {
                "sync" => shell.app.sync_all(),
                "pause" => shell
                    .app
                    .pause_all(Some(std::time::Duration::from_secs(3600))),
                "resume" => shell.app.resume_all(),
                "open" => crate::show_window(handle, None),
                "drive" => {
                    let url = match shell.app.settings().root_folder_id {
                        Some(root) => drivesync_platform::drive_folder_url(&root),
                        None => "https://drive.google.com".into(),
                    };
                    let _ = drivesync_platform::open_url(&url);
                }
                "quit" => handle.exit(0),
                _ => {}
            }
            refresh(handle);
        })
        .build(handle)?;
    Ok(())
}

/// Rebuilds the menu so the status line and pause item are current.
pub fn refresh(handle: &AppHandle) {
    if let (Some(tray), Ok(menu)) = (handle.tray_by_id(TRAY_ID), build_menu(handle)) {
        let _ = tray.set_menu(Some(menu));
        let (line, _) = status_line(handle);
        let _ = tray.set_tooltip(Some(format!("Drive Sync: {line}")));
    }
}
