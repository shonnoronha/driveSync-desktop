//! OS integration that the desktop shell's plugins don't cover, behind the service's small traits:
//! - [`network::SystemNetwork`]: metered connections, and [`network::watch`] for the network coming back
//!   (NetworkManager over D-Bus on Linux);
//! - [`power::watch_sleep`]: suspend and resume (logind on Linux), and [`power::SystemPower`]: a low battery
//!   (UPower on Linux);
//! - [`appearance`]: the desktop's light or dark preference (the XDG desktop portal on Linux);
//! - [`notify::DesktopNotifier`]: desktop notifications (the freedesktop service on Linux);
//! - [`badge`]: the status dot drawn on the tray icon;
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

    /// NetworkManager's "connected with full internet access" state.
    #[cfg(target_os = "linux")]
    const NM_CONNECTED_GLOBAL: u32 = 70;

    /// Calls `on_change(online)` from a background thread whenever the OS's network state flips between online
    /// and offline. Does nothing where the OS can't tell (the periodic check still catches up).
    pub fn watch(on_change: impl Fn(bool) + Send + 'static) {
        #[cfg(target_os = "linux")]
        {
            let spawned = std::thread::Builder::new()
                .name("network-watch".into())
                .spawn(move || {
                    if let Err(e) = watch_linux(&on_change) {
                        tracing::info!("network changes unavailable: {e}");
                    }
                });
            if let Err(e) = spawned {
                tracing::warn!("network watch: {e}");
            }
        }
        #[cfg(not(target_os = "linux"))]
        drop(on_change);
    }

    #[cfg(target_os = "linux")]
    fn watch_linux(on_change: &dyn Fn(bool)) -> zbus::Result<()> {
        let conn = zbus::blocking::Connection::system()?;
        let proxy = zbus::blocking::Proxy::new(
            &conn,
            "org.freedesktop.NetworkManager",
            "/org/freedesktop/NetworkManager",
            "org.freedesktop.NetworkManager",
        )?;
        let signals = proxy.receive_signal("StateChanged")?;
        let mut online = proxy.get_property::<u32>("State")? >= NM_CONNECTED_GLOBAL;
        for msg in signals {
            let Ok(state) = msg.body().deserialize::<u32>() else {
                continue;
            };
            let now = state >= NM_CONNECTED_GLOBAL;
            if now != online {
                online = now;
                on_change(online);
            }
        }
        Ok(())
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

pub mod power {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use drivesync_service::PowerStatus;

    /// Below this charge, on battery, background syncs wait.
    pub const LOW_BATTERY_PERCENT: f64 = 20.0;

    /// Asks the OS whether the computer runs on a low battery, at most every minute.
    #[derive(Default)]
    pub struct SystemPower {
        cache: Mutex<Option<(Instant, bool)>>,
    }

    impl SystemPower {
        pub fn new() -> Self {
            Self::default()
        }

        /// Whether this OS can tell at all (the setting is hidden where it can't).
        pub fn is_supported() -> bool {
            cfg!(target_os = "linux")
        }

        #[cfg(target_os = "linux")]
        fn query() -> Option<bool> {
            use zbus::blocking::{Connection, Proxy};
            let conn = Connection::system().ok()?;
            let upower = Proxy::new(
                &conn,
                "org.freedesktop.UPower",
                "/org/freedesktop/UPower",
                "org.freedesktop.UPower",
            )
            .ok()?;
            let on_battery: bool = upower.get_property("OnBattery").ok()?;
            if !on_battery {
                return Some(false);
            }
            // The combined battery of the computer. WarningLevel: 3 low, 4 critical, 5 action.
            let device = Proxy::new(
                &conn,
                "org.freedesktop.UPower",
                "/org/freedesktop/UPower/devices/DisplayDevice",
                "org.freedesktop.UPower.Device",
            )
            .ok()?;
            let percentage: f64 = device.get_property("Percentage").ok()?;
            let warning: u32 = device.get_property("WarningLevel").unwrap_or(0);
            Some(is_low(on_battery, percentage, warning))
        }

        #[cfg(not(target_os = "linux"))]
        fn query() -> Option<bool> {
            None
        }
    }

    /// On battery, and either below [`LOW_BATTERY_PERCENT`] or below the OS's own "low" warning.
    pub fn is_low(on_battery: bool, percentage: f64, warning_level: u32) -> bool {
        on_battery && (percentage < LOW_BATTERY_PERCENT || warning_level >= 3)
    }

    impl PowerStatus for SystemPower {
        fn battery_low(&self) -> bool {
            let mut cache = self.cache.lock().unwrap();
            if let Some((at, value)) = *cache
                && at.elapsed() < Duration::from_secs(60)
            {
                return value;
            }
            let value = Self::query().unwrap_or(false);
            *cache = Some((Instant::now(), value));
            value
        }
    }

    /// Calls `before_sleep` (from a background thread) when the computer is about to suspend, holding a short
    /// logind "delay" lock until it returns so transfers can stop cleanly, and `after_wake` on resume. Linux only;
    /// elsewhere the scheduler notices the clock jump after a resume.
    pub fn watch_sleep(
        before_sleep: impl Fn() + Send + 'static,
        after_wake: impl Fn() + Send + 'static,
    ) {
        #[cfg(target_os = "linux")]
        {
            let spawned = std::thread::Builder::new()
                .name("sleep-watch".into())
                .spawn(move || {
                    if let Err(e) = linux::run(&before_sleep, &after_wake) {
                        tracing::info!("sleep signals unavailable: {e}");
                    }
                });
            if let Err(e) = spawned {
                tracing::warn!("sleep watch: {e}");
            }
        }
        #[cfg(not(target_os = "linux"))]
        drop((before_sleep, after_wake));
    }

    #[cfg(target_os = "linux")]
    mod linux {
        use zbus::blocking::{Connection, Proxy};
        use zbus::zvariant::OwnedFd;

        pub fn run(before: &dyn Fn(), after: &dyn Fn()) -> zbus::Result<()> {
            let conn = Connection::system()?;
            let proxy = Proxy::new(
                &conn,
                "org.freedesktop.login1",
                "/org/freedesktop/login1",
                "org.freedesktop.login1.Manager",
            )?;
            // Holding the returned descriptor delays sleep (up to logind's InhibitDelayMaxSec, 5 s by default).
            let inhibit = || -> Option<OwnedFd> {
                proxy
                    .call(
                        "Inhibit",
                        &("sleep", "Drive Sync", "Stopping file transfers", "delay"),
                    )
                    .map_err(|e| tracing::info!("no sleep delay lock: {e}"))
                    .ok()
            };
            let mut lock = inhibit();
            for msg in proxy.receive_signal("PrepareForSleep")? {
                let Ok(going) = msg.body().deserialize::<bool>() else {
                    continue;
                };
                if going {
                    before();
                    drop(lock.take()); // let the computer sleep
                } else {
                    after();
                    lock = inhibit();
                }
            }
            Ok(())
        }
    }
}

pub mod appearance {
    //! The desktop's light/dark preference, from the XDG desktop portal's `org.freedesktop.appearance`
    //! `color-scheme` (GNOME, KDE, Cinnamon, ...). WebKitGTK doesn't always follow it, so the window is told.

    /// `Some(true)` when the desktop prefers dark, `Some(false)` light, `None` when it has no preference or
    /// can't tell.
    pub fn prefers_dark() -> Option<bool> {
        #[cfg(target_os = "linux")]
        {
            linux::read().ok().flatten()
        }
        #[cfg(not(target_os = "linux"))]
        {
            None
        }
    }

    /// Calls `on_change` (from a background thread) whenever the desktop's preference changes.
    pub fn watch(on_change: impl Fn(Option<bool>) + Send + 'static) {
        #[cfg(target_os = "linux")]
        {
            let spawned = std::thread::Builder::new()
                .name("appearance-watch".into())
                .spawn(move || {
                    if let Err(e) = linux::watch(&on_change) {
                        tracing::info!("desktop appearance unavailable: {e}");
                    }
                });
            if let Err(e) = spawned {
                tracing::warn!("appearance watch: {e}");
            }
        }
        #[cfg(not(target_os = "linux"))]
        drop(on_change);
    }

    /// The portal's values: 0 no preference, 1 prefer dark, 2 prefer light.
    pub fn from_color_scheme(value: u32) -> Option<bool> {
        match value {
            1 => Some(true),
            2 => Some(false),
            _ => None,
        }
    }

    #[cfg(target_os = "linux")]
    mod linux {
        use zbus::blocking::{Connection, Proxy};
        use zbus::zvariant::{OwnedValue, Value};

        const NAMESPACE: &str = "org.freedesktop.appearance";
        const KEY: &str = "color-scheme";

        fn proxy(conn: &Connection) -> zbus::Result<Proxy<'_>> {
            Proxy::new(
                conn,
                "org.freedesktop.portal.Desktop",
                "/org/freedesktop/portal/desktop",
                "org.freedesktop.portal.Settings",
            )
        }

        /// Older portals wrap the value in one more variant.
        fn as_u32(v: &Value<'_>) -> Option<u32> {
            match v {
                Value::U32(n) => Some(*n),
                Value::Value(inner) => as_u32(inner),
                _ => None,
            }
        }

        pub fn read() -> zbus::Result<Option<bool>> {
            let conn = Connection::session()?;
            let p = proxy(&conn)?;
            let value: OwnedValue = match p.call("ReadOne", &(NAMESPACE, KEY)) {
                Ok(v) => v,
                Err(_) => p.call("Read", &(NAMESPACE, KEY))?,
            };
            Ok(as_u32(&value).and_then(super::from_color_scheme))
        }

        pub fn watch(on_change: &dyn Fn(Option<bool>)) -> zbus::Result<()> {
            let conn = Connection::session()?;
            let p = proxy(&conn)?;
            for msg in p.receive_signal("SettingChanged")? {
                let Ok((namespace, key, value)) =
                    msg.body().deserialize::<(String, String, OwnedValue)>()
                else {
                    continue;
                };
                if namespace == NAMESPACE && key == KEY {
                    on_change(as_u32(&value).and_then(super::from_color_scheme));
                }
            }
            Ok(())
        }
    }
}

pub mod badge {
    //! A status dot in the bottom-right corner of the tray icon, cut out from the icon by a transparent ring so
    //! it reads on any panel color.

    /// Draws the dot on an RGBA image (`width` × `height`, 4 bytes per pixel), anti-aliased.
    pub fn draw(rgba: &mut [u8], width: u32, height: u32, color: u32) {
        let (w, h) = (width as f64, height as f64);
        let radius = w.min(h) * 0.24;
        let ring = (w.min(h) * 0.07).max(1.0);
        let (cx, cy) = (w - radius - 0.5, h - radius - 0.5);
        let [r, g, b] = [(color >> 16) as u8, (color >> 8) as u8, color as u8];
        for y in 0..height {
            for x in 0..width {
                let i = ((y * width + x) * 4) as usize;
                let Some(px) = rgba.get_mut(i..i + 4) else {
                    return;
                };
                let d = ((x as f64 - cx).powi(2) + (y as f64 - cy).powi(2)).sqrt();
                // How much of this pixel the dot covers, and how much the ring around it.
                let dot = (radius + 0.5 - d).clamp(0.0, 1.0);
                let cut = (radius + ring + 0.5 - d).clamp(0.0, 1.0);
                if cut <= 0.0 {
                    continue;
                }
                let keep = 1.0 - cut;
                let alpha = f64::from(px[3]) * keep;
                let out_a = alpha + 255.0 * dot;
                if out_a <= 0.0 {
                    px[3] = 0;
                    continue;
                }
                for (c, dot_c) in px[..3].iter_mut().zip([r, g, b]) {
                    let v = (f64::from(*c) * alpha + f64::from(dot_c) * 255.0 * dot) / out_a;
                    *c = v.round().clamp(0.0, 255.0) as u8;
                }
                px[3] = out_a.round().min(255.0) as u8;
            }
        }
    }
}

pub mod notify {
    use std::sync::Arc;

    #[cfg(target_os = "linux")]
    use drivesync_service::NoticeKind;
    use drivesync_service::{Notice, Notifier};

    /// What to do when the user clicks a notification.
    pub type ClickHandler = Arc<dyn Fn(&Notice) + Send + Sync>;

    /// Desktop notifications. Shown from a background thread, never blocking a sync. On Linux a click calls the
    /// click handler (the thread waits until the notification is clicked or closed).
    pub struct DesktopNotifier {
        app_name: String,
        on_click: Option<ClickHandler>,
    }

    impl DesktopNotifier {
        pub fn new(app_name: &str) -> Self {
            DesktopNotifier {
                app_name: app_name.into(),
                on_click: None,
            }
        }

        /// Called from a background thread when the user clicks a notification.
        pub fn on_click(mut self, handler: impl Fn(&Notice) + Send + Sync + 'static) -> Self {
            self.on_click = Some(Arc::new(handler));
            self
        }
    }

    impl Notifier for DesktopNotifier {
        fn notify(&self, notice: Notice) {
            let app = self.app_name.clone();
            let on_click = self.on_click.clone();
            std::thread::spawn(move || {
                let mut n = notify_rust::Notification::new();
                n.appname(&app)
                    .summary(&notice.title)
                    .body(&notice.body)
                    .icon("drive-sync");
                #[cfg(target_os = "linux")]
                {
                    let urgency = match notice.kind {
                        NoticeKind::NeedsAttention => notify_rust::Urgency::Critical,
                        NoticeKind::Conflicts => notify_rust::Urgency::Normal,
                        NoticeKind::Errors | NoticeKind::Info => notify_rust::Urgency::Low,
                    };
                    n.urgency(urgency);
                    if on_click.is_some() {
                        // The "default" action is what a click on the notification itself invokes.
                        n.action("default", "Open");
                    }
                }
                match n.show() {
                    #[cfg(target_os = "linux")]
                    Ok(handle) => {
                        if let Some(on_click) = on_click {
                            handle.wait_for_action(|action| {
                                if action == "default" {
                                    on_click(&notice);
                                }
                            });
                        }
                    }
                    #[cfg(not(target_os = "linux"))]
                    Ok(_) => drop(on_click),
                    Err(e) => tracing::warn!("notification failed: {e}"),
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

/// The Drive web page of a file (its preview).
pub fn drive_file_url(file_id: &str) -> String {
    format!("https://drive.google.com/file/d/{file_id}/view")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_low_battery_is_on_battery_and_low_by_charge_or_by_the_os() {
        assert!(power::is_low(true, 15.0, 1));
        assert!(power::is_low(true, 40.0, 3), "the OS says low");
        assert!(!power::is_low(true, 40.0, 1));
        assert!(!power::is_low(false, 5.0, 4), "charging is never low");
    }

    #[test]
    fn the_portal_color_scheme_maps_to_dark_light_or_nothing() {
        assert_eq!(appearance::from_color_scheme(1), Some(true));
        assert_eq!(appearance::from_color_scheme(2), Some(false));
        assert_eq!(appearance::from_color_scheme(0), None);
    }

    #[test]
    fn the_badge_colors_the_corner_and_cuts_a_ring_but_leaves_the_rest() {
        let (w, h) = (64u32, 64u32);
        let mut img = vec![200u8; (w * h * 4) as usize]; // opaque grey everywhere
        badge::draw(&mut img, w, h, 0x3D7BF7);
        let px = |x: u32, y: u32| {
            let i = ((y * w + x) * 4) as usize;
            [img[i], img[i + 1], img[i + 2], img[i + 3]]
        };
        assert_eq!(
            px(5, 5),
            [200, 200, 200, 200],
            "far from the dot: untouched"
        );
        let r = 64.0 * 0.24;
        let c = (64.0 - r - 0.5) as u32;
        assert_eq!(px(c, c), [0x3D, 0x7B, 0xF7, 255], "the dot's middle");
        let ring = (64.0 - 2.0 * r - 0.5 - 2.0) as u32;
        assert_eq!(px(ring, c)[3], 0, "a transparent ring around the dot");
    }

    #[test]
    fn drive_links() {
        assert_eq!(
            drive_file_url("abc"),
            "https://drive.google.com/file/d/abc/view"
        );
        assert_eq!(
            drive_folder_url("f"),
            "https://drive.google.com/drive/folders/f"
        );
    }
}
