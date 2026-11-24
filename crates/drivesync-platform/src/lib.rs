//! OS integration that the desktop shell's plugins don't cover, behind the service's small traits:
//! - [`network::SystemNetwork`]: metered connections (NetworkManager over D-Bus on Linux);
//! - [`notify::DesktopNotifier`]: desktop notifications (the freedesktop service on Linux);
//! - [`open_url`], [`reveal`]: the browser and the file manager.

pub mod network {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use drivesync_service::NetworkStatus;

    /// Asks the OS whether the active connection is metered, at most every 30 seconds.
    #[derive(Default)]
    pub struct SystemNetwork {
        cache: Mutex<Option<(Instant, bool)>>,
    }

    impl SystemNetwork {
        pub fn new() -> Self {
            Self::default()
        }

        #[cfg(target_os = "linux")]
        fn query() -> Option<bool> {
            // NetworkManager's Metered: 0 unknown, 1 yes, 2 no, 3 guess-yes, 4 guess-no.
            let conn = zbus::blocking::Connection::system().ok()?;
            let proxy = zbus::blocking::Proxy::new(
                &conn,
                "org.freedesktop.NetworkManager",
                "/org/freedesktop/NetworkManager",
                "org.freedesktop.NetworkManager",
            )
            .ok()?;
            let metered: u32 = proxy.get_property("Metered").ok()?;
            Some(matches!(metered, 1 | 3))
        }

        #[cfg(not(target_os = "linux"))]
        fn query() -> Option<bool> {
            None // Windows (ConnectionCost) and macOS (NWPath) come with those platforms.
        }

        /// Whether this OS can tell at all (the setting is hidden where it can't).
        pub fn is_supported() -> bool {
            cfg!(target_os = "linux")
        }
    }

    impl NetworkStatus for SystemNetwork {
        fn is_metered(&self) -> bool {
            let mut cache = self.cache.lock().unwrap();
            if let Some((at, value)) = *cache
                && at.elapsed() < Duration::from_secs(30)
            {
                return value;
            }
            let value = Self::query().unwrap_or(false);
            *cache = Some((Instant::now(), value));
            value
        }
    }
}

pub mod notify {
    use drivesync_service::{NoticeKind, Notifier};

    /// Desktop notifications. Shown from a background thread, never blocking a sync.
    pub struct DesktopNotifier {
        app_name: String,
    }

    impl DesktopNotifier {
        pub fn new(app_name: &str) -> Self {
            DesktopNotifier {
                app_name: app_name.into(),
            }
        }
    }

    impl Notifier for DesktopNotifier {
        fn notify(&self, kind: NoticeKind, title: &str, body: &str) {
            let (app, title, body) = (self.app_name.clone(), title.to_string(), body.to_string());
            std::thread::spawn(move || {
                let mut n = notify_rust::Notification::new();
                n.appname(&app)
                    .summary(&title)
                    .body(&body)
                    .icon("drive-sync");
                #[cfg(target_os = "linux")]
                {
                    let urgency = match kind {
                        NoticeKind::NeedsAttention => notify_rust::Urgency::Critical,
                        NoticeKind::Conflicts => notify_rust::Urgency::Normal,
                        NoticeKind::Errors => notify_rust::Urgency::Low,
                    };
                    n.urgency(urgency);
                }
                #[cfg(not(target_os = "linux"))]
                let _ = kind;
                if let Err(e) = n.show() {
                    tracing::warn!("notification failed: {e}");
                }
            });
        }
    }
}

use std::path::Path;
use std::process::Command;

/// Opens a URL in the default browser.
pub fn open_url(url: &str) -> std::io::Result<()> {
    #[cfg(target_os = "linux")]
    let mut cmd = Command::new("xdg-open");
    #[cfg(target_os = "macos")]
    let mut cmd = Command::new("open");
    #[cfg(target_os = "windows")]
    let mut cmd = {
        let mut c = Command::new("cmd");
        c.args(["/C", "start", ""]);
        c
    };
    cmd.arg(url).spawn().map(|_| ())
}

/// Shows a file or folder in the file manager (selected where the file manager supports it).
pub fn reveal(path: &Path) -> std::io::Result<()> {
    #[cfg(target_os = "linux")]
    {
        // The FileManager1 D-Bus interface selects the item (Nemo, Nautilus, Dolphin, ...); fall back to opening
        // the folder.
        let uri = format!("file://{}", path.display());
        let shown = zbus::blocking::Connection::session().ok().and_then(|c| {
            c.call_method(
                Some("org.freedesktop.FileManager1"),
                "/org/freedesktop/FileManager1",
                Some("org.freedesktop.FileManager1"),
                "ShowItems",
                &(vec![uri.as_str()], ""),
            )
            .ok()
        });
        if shown.is_some() {
            return Ok(());
        }
        let folder = if path.is_dir() {
            path
        } else {
            path.parent().unwrap_or(path)
        };
        Command::new("xdg-open").arg(folder).spawn().map(|_| ())
    }
    #[cfg(target_os = "macos")]
    {
        Command::new("open").arg("-R").arg(path).spawn().map(|_| ())
    }
    #[cfg(target_os = "windows")]
    {
        Command::new("explorer")
            .arg(format!("/select,{}", path.display()))
            .spawn()
            .map(|_| ())
    }
}

/// The Drive web page of a folder.
pub fn drive_folder_url(folder_id: &str) -> String {
    format!("https://drive.google.com/drive/folders/{folder_id}")
}
