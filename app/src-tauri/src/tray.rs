//! The tray icon (StatusNotifierItem via Ayatana AppIndicator on Linux): a status dot on the icon, and a menu
//! with the status line, sync now, pause choices, recent files, the window, Google Drive and quit.

use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use drivesync_service::{Overall, WaitReason};
use tauri::image::Image;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Manager};

use crate::commands::Shell;

const TRAY_ID: &str = "main";
const ICON: &[u8] = include_bytes!("../icons/tray.png");
const RECENT_FILES: usize = 6;
/// Menu ids of recent files: this prefix, the pair id, a separator and the path.
const RECENT_PREFIX: &str = "recent\u{1f}";
const PAUSE_CHOICES: [(u32, &str); 4] = [
    (30, "For 30 minutes"),
    (60, "For 1 hour"),
    (8 * 60, "For 8 hours"),
    (0, "Until I resume"),
];

const GREY: u32 = 0x8E8E93;
const AMBER: u32 = 0xE0A100;
const RED: u32 = 0xE5484D;

/// The badge color last drawn, so the icon is only replaced when it changes.
static DRAWN: Mutex<Option<Option<u32>>> = Mutex::new(None);

fn plural(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

/// "15:30", or "Tue 01:30" when it isn't today.
fn clock(t: SystemTime) -> String {
    let at = chrono::DateTime::<chrono::Local>::from(t);
    if at.date_naive() == chrono::Local::now().date_naive() {
        at.format("%H:%M").to_string()
    } else {
        at.format("%a %H:%M").to_string()
    }
}

/// Menu labels treat `&` as a keyboard-shortcut marker; `&&` is a plain ampersand.
fn label(text: &str) -> String {
    let short: String = if text.chars().count() > 48 {
        let chars: Vec<char> = text.chars().collect();
        let head: String = chars[..30].iter().collect();
        let tail: String = chars[chars.len() - 15..].iter().collect();
        format!("{head}…{tail}")
    } else {
        text.to_string()
    };
    short.replace('&', "&&")
}

/// The status line, the badge color (none when all is well) and whether syncing is paused.
fn status(handle: &AppHandle) -> (String, Option<u32>, bool) {
    let Some(shell) = handle.try_state::<Shell>() else {
        return ("Drive Sync".into(), None, false);
    };
    let app = &shell.app;
    match app.overall() {
        Overall::SignedOut => ("Not signed in".into(), None, false),
        Overall::NoFolders => ("No folders yet".into(), None, false),
        Overall::UpToDate => ("Up to date".into(), None, false),
        Overall::Syncing { folders } => (
            format!("Syncing {}…", plural(folders, "folder", "folders")),
            Some(app.settings().accent),
            false,
        ),
        Overall::Paused => {
            let line = match app.paused_until() {
                Some(t) => format!("Paused until {}", clock(t)),
                None => "Paused".into(),
            };
            (line, Some(GREY), true)
        }
        Overall::Waiting(WaitReason::Metered) => (
            "Waiting for a network that isn't metered".into(),
            Some(GREY),
            false,
        ),
        Overall::Waiting(WaitReason::LowBattery) => {
            ("Waiting: the battery is low".into(), Some(GREY), false)
        }
        Overall::NeedsAttention { folders } => (
            format!(
                "{} attention",
                plural(folders, "folder needs", "folders need")
            ),
            Some(AMBER),
            false,
        ),
        Overall::Errors { folders } => (
            format!(
                "Some files didn't sync in {}",
                plural(folders, "folder", "folders")
            ),
            Some(RED),
            false,
        ),
    }
}

fn build_menu(handle: &AppHandle, line: &str, paused: bool) -> tauri::Result<Menu<tauri::Wry>> {
    let status = MenuItem::with_id(handle, "status", label(line), false, None::<&str>)?;
    let sync = MenuItem::with_id(handle, "sync", "Sync now", true, None::<&str>)?;
    let resume = MenuItem::with_id(handle, "resume", "Resume syncing", true, None::<&str>)?;
    let pause_items: Vec<MenuItem<tauri::Wry>> = PAUSE_CHOICES
        .iter()
        .map(|(minutes, text)| {
            MenuItem::with_id(
                handle,
                format!("pause:{minutes}"),
                *text,
                true,
                None::<&str>,
            )
        })
        .collect::<tauri::Result<_>>()?;
    let pause_refs: Vec<&dyn tauri::menu::IsMenuItem<tauri::Wry>> = pause_items
        .iter()
        .map(|i| i as &dyn tauri::menu::IsMenuItem<tauri::Wry>)
        .collect();
    let pause = Submenu::with_items(handle, "Pause syncing", true, &pause_refs)?;

    let recent = handle
        .try_state::<Shell>()
        .map(|s| s.app.recent_files(RECENT_FILES))
        .unwrap_or_default();
    let recent_items: Vec<MenuItem<tauri::Wry>> = if recent.is_empty() {
        vec![MenuItem::with_id(
            handle,
            "recent-none",
            "Nothing synced yet",
            false,
            None::<&str>,
        )?]
    } else {
        recent
            .iter()
            .map(|f| {
                let name = f.path.rsplit('/').next().unwrap_or(&f.path);
                MenuItem::with_id(
                    handle,
                    format!("{RECENT_PREFIX}{}\u{1f}{}", f.pair_id, f.path),
                    label(&format!("{name} — {}", f.pair_name)),
                    true,
                    None::<&str>,
                )
            })
            .collect::<tauri::Result<_>>()?
    };
    let recent_refs: Vec<&dyn tauri::menu::IsMenuItem<tauri::Wry>> = recent_items
        .iter()
        .map(|i| i as &dyn tauri::menu::IsMenuItem<tauri::Wry>)
        .collect();
    let recent_menu = Submenu::with_items(handle, "Recent files", true, &recent_refs)?;

    let update = handle
        .try_state::<Shell>()
        .and_then(|s| s.update.lock().unwrap().clone())
        .map(|v| {
            MenuItem::with_id(
                handle,
                "update",
                label(&format!("Install update {v} and restart")),
                true,
                None::<&str>,
            )
        })
        .transpose()?;
    let open = MenuItem::with_id(handle, "open", "Open Drive Sync", true, None::<&str>)?;
    let drive = MenuItem::with_id(handle, "drive", "Open Google Drive", true, None::<&str>)?;
    let quit = MenuItem::with_id(handle, "quit", "Quit", true, None::<&str>)?;
    let sep = || PredefinedMenuItem::separator(handle);
    let pause_or_resume: &dyn tauri::menu::IsMenuItem<tauri::Wry> =
        if paused { &resume } else { &pause };
    let sep1 = sep()?;
    let sep2 = sep()?;
    let sep3 = sep()?;
    let sep4 = sep()?;
    let mut items: Vec<&dyn tauri::menu::IsMenuItem<tauri::Wry>> = vec![
        &status,
        &sep1,
        &sync,
        pause_or_resume,
        &sep2,
        &recent_menu,
        &sep3,
    ];
    if let Some(update) = &update {
        items.push(update);
    }
    items.extend([
        &open as &dyn tauri::menu::IsMenuItem<tauri::Wry>,
        &drive,
        &sep4,
        &quit,
    ]);
    Menu::with_items(handle, &items)
}

/// The tray icon with a dot of `badge`'s color, or the plain icon.
fn icon(badge: Option<u32>) -> tauri::Result<Image<'static>> {
    let base = Image::from_bytes(ICON)?;
    let Some(color) = badge else {
        return Ok(base);
    };
    let (w, h) = (base.width(), base.height());
    let mut rgba = base.rgba().to_vec();
    drivesync_platform::badge::draw(&mut rgba, w, h, color);
    Ok(Image::new_owned(rgba, w, h))
}

fn on_menu(handle: &AppHandle, id: &str) {
    let shell = handle.state::<Shell>();
    if let Some(rest) = id.strip_prefix(RECENT_PREFIX) {
        if let Some((pair_id, path)) = rest.split_once('\u{1f}')
            && let Ok(Some(pair)) = shell.app.db.pair(pair_id)
        {
            let mut abs = std::path::PathBuf::from(&pair.local_path);
            abs.extend(path.split('/'));
            if let Err(e) = drivesync_platform::reveal(&abs) {
                tracing::warn!("can't show a recent file: {e}");
            }
        }
        return;
    }
    if let Some(minutes) = id
        .strip_prefix("pause:")
        .and_then(|m| m.parse::<u64>().ok())
    {
        shell
            .app
            .pause_all((minutes > 0).then(|| Duration::from_secs(minutes * 60)));
    } else {
        match id {
            "sync" => shell.app.sync_all(),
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
            "update" => {
                let handle = handle.clone();
                std::thread::spawn(move || {
                    if let Err(e) = crate::updates::install(&handle) {
                        tracing::warn!("update: {e}");
                        if let Some(shell) = handle.try_state::<Shell>() {
                            shell.app.announce("The update didn't install", &e);
                        }
                    }
                });
            }
            _ => {}
        }
    }
    refresh(handle);
}

pub fn create(handle: &AppHandle) -> tauri::Result<()> {
    let (line, badge, paused) = status(handle);
    TrayIconBuilder::with_id(TRAY_ID)
        .icon(icon(badge)?)
        .tooltip(format!("Drive Sync: {line}"))
        .menu(&build_menu(handle, &line, paused)?)
        .show_menu_on_left_click(true)
        .on_menu_event(|handle, event| on_menu(handle, event.id().as_ref()))
        .build(handle)?;
    *DRAWN.lock().unwrap() = Some(badge);
    Ok(())
}

/// Brings the menu, tooltip and icon up to date.
pub fn refresh(handle: &AppHandle) {
    let Some(tray) = handle.tray_by_id(TRAY_ID) else {
        return;
    };
    let (line, badge, paused) = status(handle);
    if let Ok(menu) = build_menu(handle, &line, paused) {
        let _ = tray.set_menu(Some(menu));
    }
    let _ = tray.set_tooltip(Some(format!("Drive Sync: {line}")));
    let mut drawn = DRAWN.lock().unwrap();
    if *drawn != Some(badge) {
        match icon(badge) {
            Ok(image) => {
                let _ = tray.set_icon(Some(image));
                *drawn = Some(badge);
            }
            Err(e) => tracing::warn!("tray icon: {e}"),
        }
    }
}
