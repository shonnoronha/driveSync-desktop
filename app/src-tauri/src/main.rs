//! Drive Sync for desktop: the shell around the sync service. It owns the tray icon, the window (created on
//! demand and destroyed when closed, so the background process is only the Rust service), start on login and
//! single-instance handling. All sync logic lives in the drivesync-* crates.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod commands;
mod tray;
mod updates;
mod views;

use std::sync::{Arc, Mutex};

use drivesync_db::AppDirs;
use drivesync_ipc::{EVENT_ADD_FOLDER, EVENT_NAVIGATE, EVENT_PROGRESS, EVENT_STATE, ProgressEvent};
use drivesync_platform::network::SystemNetwork;
use drivesync_platform::notify::DesktopNotifier;
use drivesync_platform::power::SystemPower;
use drivesync_service::{App, Event, Notice, NoticeKind};
use tauri::{AppHandle, Emitter, Manager, RunEvent, WebviewUrl, WebviewWindowBuilder};

use commands::Shell;

pub const MAIN_WINDOW: &str = "main";

/// Shows the window on `page`, creating the window when it was closed (or never opened).
pub fn show_window(handle: &AppHandle, page: Option<&str>) {
    if let Some(w) = handle.get_webview_window(MAIN_WINDOW) {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        if let Some(page) = page {
            let _ = handle.emit(EVENT_NAVIGATE, page);
        }
    } else {
        // A new window can't hear events until its page has loaded: it asks for the page instead.
        if let Some(shell) = handle.try_state::<Shell>() {
            *shell.pending_page.lock().unwrap() = page.map(String::from);
        }
        let built = WebviewWindowBuilder::new(handle, MAIN_WINDOW, WebviewUrl::default())
            .title("Drive Sync")
            .inner_size(1000.0, 680.0)
            .min_inner_size(720.0, 480.0)
            .build();
        if let Err(e) = built {
            tracing::error!("can't open the window: {e}");
        }
    }
}

/// Where a clicked notification leads: the folder it is about, or the conflicts.
fn notice_page(notice: &Notice) -> Option<String> {
    match (notice.kind, &notice.pair_id) {
        (NoticeKind::Conflicts, _) => Some("conflicts".into()),
        (_, Some(id)) => Some(drivesync_ipc::folder_page(id)),
        _ => None,
    }
}

pub fn apply_autostart(handle: &AppHandle, wanted: bool) {
    commands::sync_autostart(handle, wanted);
}

/// A daily log file, keeping as many days as the "keep activity and logs" setting.
fn init_logging(
    dirs: &AppDirs,
    keep_days: u32,
) -> Option<tracing_appender::non_blocking::WorkerGuard> {
    use tracing_subscriber::prelude::*;
    let filter = tracing_subscriber::EnvFilter::try_from_env("DRIVESYNC_LOG")
        .unwrap_or_else(|_| "info".into());
    let _ = std::fs::create_dir_all(&dirs.logs);
    let appender = tracing_appender::rolling::Builder::new()
        .rotation(tracing_appender::rolling::Rotation::DAILY)
        .filename_prefix("drive-sync")
        .filename_suffix("log")
        .max_log_files(keep_days.max(1) as usize)
        .build(&dirs.logs)
        .ok()?;
    let (file, guard) = tracing_appender::non_blocking(appender);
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
    let keep_days = drivesync_db::Settings::load(&dirs.settings()).log_retention_days;
    let _log_guard = init_logging(&dirs, keep_days);

    let app = match App::open(dirs) {
        Ok(app) => app,
        Err(e) => {
            eprintln!("Drive Sync can't start: {}", e.message);
            std::process::exit(1);
        }
    };
    app.set_network(Arc::new(SystemNetwork::new()));
    app.set_power(Arc::new(SystemPower::new()));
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
        .plugin(tauri_plugin_updater::Builder::new().build())
        .on_window_event(|window, event| match event {
            // A folder dropped on the window starts "Add folder" with it.
            tauri::WindowEvent::DragDrop(tauri::DragDropEvent::Drop { paths, .. }) => {
                if let Some(dir) = paths.iter().find(|p| p.is_dir()) {
                    let _ = window.emit(EVENT_ADD_FOLDER, dir.display().to_string());
                }
            }
            // The user closed the window (quitting doesn't come through here).
            tauri::WindowEvent::CloseRequested { .. } => {
                if let Some(shell) = window.try_state::<Shell>() {
                    shell.app.window_closed();
                }
            }
            _ => {}
        })
        .plugin(tauri_plugin_window_state::Builder::default().build())
        .manage(Shell {
            app: app.clone(),
            sign_in: Mutex::new(None),
            system_dark: Mutex::new(drivesync_platform::appearance::prefers_dark()),
            pending_page: Mutex::new(None),
            update: Mutex::new(None),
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
            commands::open_logs,
            commands::folder_summary,
            commands::take_page,
            commands::storage,
            commands::recycled,
            commands::check_updates,
            commands::install_update,
            commands::vault_begin,
            commands::vault_confirm,
            commands::vault_restore,
            commands::quit,
        ])
        .setup(move |tauri_app| {
            let handle = tauri_app.handle().clone();
            let clicked = handle.clone();
            app.set_notifier(Arc::new(DesktopNotifier::new("Drive Sync").on_click(
                move |notice| show_window(&clicked, notice_page(notice).as_deref()),
            )));
            tray::create(&handle)?;
            updates::start(handle.clone());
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
            let (net, sleepy, awake) = (app.clone(), app.clone(), app.clone());
            drivesync_platform::network::watch(move |online| net.network_changed(online));
            drivesync_platform::power::watch_sleep(
                move || sleepy.prepare_for_sleep(std::time::Duration::from_secs(3)),
                move || awake.woke_up(),
            );
            let looks = handle.clone();
            drivesync_platform::appearance::watch(move |dark| {
                if let Some(shell) = looks.try_state::<Shell>() {
                    *shell.system_dark.lock().unwrap() = dark;
                }
                let _ = looks.emit(EVENT_STATE, ());
            });
            // Battery and metered waits change without an event: look once a minute.
            let ticker = handle.clone();
            let watched = app.clone();
            let _ = std::thread::Builder::new()
                .name("tray-ticker".into())
                .spawn(move || {
                    let mut waiting = watched.waiting_reason();
                    loop {
                        std::thread::sleep(std::time::Duration::from_secs(60));
                        let now = watched.waiting_reason();
                        if now != waiting {
                            waiting = now;
                            let _ = ticker.emit(EVENT_STATE, ());
                            tray::refresh(&ticker);
                        }
                    }
                });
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
