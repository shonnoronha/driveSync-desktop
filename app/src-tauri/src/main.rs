//! Drive Sync for desktop: the shell around the sync service. It owns the tray icon, the window (created on
//! demand and destroyed when closed, so the background process is only the Rust service), start on login and
//! single-instance handling. All sync logic lives in the drivesync-* crates.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod tray;
mod views;

use std::sync::{Arc, Mutex};

use drivesync_db::AppDirs;
use drivesync_ipc::{EVENT_NAVIGATE, EVENT_PROGRESS, EVENT_STATE, ProgressEvent};
use drivesync_platform::network::SystemNetwork;
use drivesync_platform::notify::DesktopNotifier;
use drivesync_service::{App, Event};
use tauri::{AppHandle, Emitter, Manager, RunEvent, WebviewUrl, WebviewWindowBuilder};

use commands::Shell;

pub const MAIN_WINDOW: &str = "main";

/// Shows the window, creating it when it was closed (or never opened).
pub fn show_window(handle: &AppHandle, page: Option<&str>) {
    if let Some(w) = handle.get_webview_window(MAIN_WINDOW) {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    } else {
        let built = WebviewWindowBuilder::new(handle, MAIN_WINDOW, WebviewUrl::default())
            .title("Drive Sync")
            .inner_size(1000.0, 680.0)
            .min_inner_size(720.0, 480.0)
            .build();
        if let Err(e) = built {
            tracing::error!("can't open the window: {e}");
            return;
        }
    }
    if let Some(page) = page {
        let _ = handle.emit(EVENT_NAVIGATE, page);
    }
}

pub fn apply_autostart(handle: &AppHandle, wanted: bool) {
    commands::sync_autostart(handle, wanted);
}

fn init_logging(dirs: &AppDirs) -> Option<tracing_appender::non_blocking::WorkerGuard> {
    use tracing_subscriber::prelude::*;
    let filter = tracing_subscriber::EnvFilter::try_from_env("DRIVESYNC_LOG")
        .unwrap_or_else(|_| "info".into());
    let _ = std::fs::create_dir_all(&dirs.logs);
    let (file, guard) = tracing_appender::non_blocking(tracing_appender::rolling::daily(
        &dirs.logs,
        "drive-sync.log",
    ));
    let stderr = cfg!(debug_assertions).then(tracing_subscriber::fmt::layer);
    tracing_subscriber::registry()
        .with(filter)
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(file)
                .with_ansi(false),
        )
        .with(stderr)
        .try_init()
        .ok()?;
    Some(guard)
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let background = args.iter().any(|a| a == "--background");
    let dirs = AppDirs::resolve();
    let _log_guard = init_logging(&dirs);

    let app = match App::open(dirs) {
        Ok(app) => app,
        Err(e) => {
            eprintln!("Drive Sync can't start: {}", e.message);
            std::process::exit(1);
        }
    };
    app.set_notifier(Arc::new(DesktopNotifier::new("Drive Sync")));
    app.set_network(Arc::new(SystemNetwork::new()));
    let service = app.clone();

    let built = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|handle, argv, _cwd| {
            // A second launch: hand its request to this instance and let it exit.
            if argv.iter().any(|a| a == "--sync-now") {
                if let Some(shell) = handle.try_state::<Shell>() {
                    shell.app.sync_all();
                }
            } else if !argv.iter().any(|a| a == "--background") {
                show_window(handle, None);
            }
        }))
        .plugin(tauri_plugin_autostart::init(
            tauri_plugin_autostart::MacosLauncher::LaunchAgent,
            Some(vec!["--background"]),
        ))
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_window_state::Builder::default().build())
        .manage(Shell {
            app: app.clone(),
            sign_in: Mutex::new(None),
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_state,
            commands::sign_in,
            commands::cancel_sign_in,
            commands::sign_out,
            commands::pick_folder,
            commands::drive_folders,
            commands::add_folder,
            commands::folder_detail,
            commands::sync_now,
            commands::pause_all,
            commands::resume_all,
            commands::set_folder_enabled,
            commands::update_folder,
            commands::remove_folder,
            commands::fix_folder,
            commands::conflicts,
            commands::answer_conflict,
            commands::activity,
            commands::update_settings,
            commands::reveal,
            commands::open_in_drive,
            commands::open_url,
            commands::export_logs,
        ])
        .setup(move |tauri_app| {
            let handle = tauri_app.handle().clone();
            tray::create(&handle)?;
            let events = handle.clone();
            app.subscribe(move |event| match event {
                Event::Progress { pair_id, progress } => {
                    let payload = ProgressEvent {
                        folder_id: pair_id.clone(),
                        progress: progress.map(views::progress),
                    };
                    let _ = events.emit(EVENT_PROGRESS, payload);
                }
                _ => {
                    let _ = events.emit(EVENT_STATE, ());
                    tray::refresh(&events);
                }
            });
            apply_autostart(&handle, app.settings().start_on_login);
            app.start();
            if !background || !app.is_signed_in() {
                show_window(&handle, None);
            }
            Ok(())
        })
        .build(tauri::generate_context!());

    let tauri_app = match built {
        Ok(a) => a,
        Err(e) => {
            eprintln!("Drive Sync can't start: {e}");
            std::process::exit(1);
        }
    };
    tauri_app.run(move |handle, event| match event {
        // The last window closed: keep syncing in the tray unless the user turned that off.
        RunEvent::ExitRequested {
            api, code: None, ..
        } => {
            if service.settings().keep_running_when_closed {
                api.prevent_exit();
            }
        }
        RunEvent::Exit => {
            service.stop();
            let _ = handle;
        }
        _ => {}
    });
}
