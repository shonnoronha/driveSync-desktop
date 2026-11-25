# Drive Sync for desktop: plan

*Version 0.2 (draft for review) · 2026-11-15 · Status: nothing built yet*

This is the plan for a desktop client of Drive Sync, written in **Rust** with a **Rust frontend**. It is meant to
be reviewed first and built later, in small milestones (section 12). Section numbers like "PRD 3.9" refer to the
Android app's requirements document (`docs/PRD.md` in the Android repository).

*Changes from 0.1: the stack moved from Kotlin/Compose to Rust (Tauri 2 + Leptos). Because the Android engine is
Kotlin, the engine is now ported to Rust and kept identical to the phone's through a shared conformance suite
(section 2.4).*

## Status (2026-11-25)

| Milestone | State |
| --- | --- |
| D0 spikes | Not run. S1 (Drive visibility across clients) waits for the Desktop OAuth client |
| D1 shared conformance suite (Android repo) | Not started. Instead, every Kotlin planner and engine test was ported to Rust one to one |
| D2 workspace + CI | Done (`ci.yml`, `release.yml`) |
| D3–D4 engine port | Done: `drivesync-core`, 203 tests ported from the phone |
| D5 local store | Done: `drivesync-local` (std::fs store, recycle folder, unmounted-volume check, watcher) |
| D6 auth + Drive + headless sync | Done: `drivesync-auth`, `drivesync-drive` (tested against an in-memory fake Drive), `drivesync` CLI |
| D7 storage | Done: `drivesync-db` (SQLite, settings, app folders) |
| D8 service | Done: `drivesync-service` (runner, scheduler, watchers, notifications on change) |
| D9 shell + platform | Done: the shell compiles and passes clippy; network-back and sleep/resume handling (NetworkManager, logind), drop a folder on the window, Ctrl+Q, log export; tray status dot, pause choices with the end time, recent files in the tray, waiting on a low battery (UPower), the desktop's dark mode (portal), the inotify watch-limit hint, a one-time "still syncing" notice |
| D10 UI | Done (`app/ui`, Leptos); builds with trunk. Files tab: sort, problems filter, show or open each file in Drive; conflicts show both versions; "Add folder" shows the folder's size first; clicking a notification opens its folder; Google storage meter and a nearly-full warning; where deleted files went; synced counts and the next full check; Activity filtered by folder and grouped by day; the window reopens where it was |
| D11 packaging | deb and rpm build locally (`cargo tauri build`); the AppImage step needs the bundler's linuxdeploy download |
| D12–D14 | Not started |

Deviations from the plan below:
- The engine's store traits are **synchronous**; each pair runs on its own worker thread. No async runtime is
  needed in the engine or the service.
- The **HTTP client** is reqwest's blocking client behind a small `Transport` trait, which the fake Drive also
  implements.
- **OAuth** is implemented by hand (PKCE, loopback listener, token refresh) instead of with the `oauth2` crate.
- **Desktop junk files** (`.DS_Store`, `.~lock.*#`, editor swap files) are skipped by the local scanner, not by the
  engine's ignore rules, until the shared rules change on the phone side.
- **Updates**: no in-app updater yet; releases are drafts on GitHub.

---

## 1. Goal and scope

### 1.1 What it does
- **Two-way sync** between folders on the computer and folders in Google Drive.
- **Same Drive folders as the phone.** The Drive side is the same "Drive Sync" root that the Android app creates
  (PRD 3.8), found by its private `appProperties` tags (`role=root`, `role=pair`, `pairId=<uuid>`, PRD 3.10).
- **Multi-device works with the phone.** A file saved on the phone reaches the computer through Drive, and back.
  Both clients must agree exactly on conflicts, conflict-copy names, temp files, ignore rules and the recycle
  folder; section 2.4 is how that is guaranteed across two languages.
- **The same safety rules** as the phone (PRD 3.9).
- **Per-folder settings** that match the phone: direction (two-way, upload-only, download-only), conflict policy
  (keep both by default), mirror deletions, mass-delete guard.

### 1.2 v1 platform
- **Linux, x86_64,** tested on the owner's machine: Linux Mint 21.3, Cinnamon, X11. That desktop has a
  StatusNotifierItem host (tray), the Secret Service (keyring), the notification service and the XDG desktop
  portal, and already has the runtime libraries the stack needs (WebKitGTK 4.1, Ayatana AppIndicator, libsecret).
- The stack builds for **Windows and macOS** with the same code; section 9 lists the per-OS work.

### 1.3 Not in v1
- **Full Drive access.** v1 uses the `drive.file` scope, like the phone. The Android app's planned Full Drive mode
  is being designed separately; the desktop follows it when it lands (section 3.5).
- **Multiple Google accounts, shared drives, "Shared with me", Google Docs export** (same as the phone).
- **File-manager integration** (Nemo/Nautilus emblems, context menus) and **on-demand files**.
- **Linux arm64, Flatpak, Windows and macOS builds.** Planned (section 9), not in the first release.

---

## 2. Tech stack decision

### 2.1 Rust frontend options

| | **Tauri 2 + Leptos** | Slint | iced | Dioxus (desktop) | egui |
| --- | --- | --- | --- | --- | --- |
| What it is | Rust app shell with the OS webview; UI written in Rust (Leptos), compiled to WebAssembly | Native toolkit; UI in `.slint` markup, logic in Rust | Native, Elm-style, pure Rust | React-like Rust UI, rendered in the OS webview | Immediate-mode, pure Rust |
| Tray, autostart, single instance, notifications, updater | **Official plugins for all of them** | Hand-rolled with separate crates | Hand-rolled | Partly (tray), rest hand-rolled | Hand-rolled |
| Packaging | **Built-in bundler: AppImage, deb, rpm, MSI, NSIS, DMG, .app**, plus signed updates | `cargo-packager` or own scripts | Own scripts | `dx bundle` (younger) | Own scripts |
| Look | Full CSS: Material 3 tokens, the phone's fonts and icons can be matched closely | Ships a Material style; very good look, less flexible | Own widgets; plain look by default | CSS, like Tauri | Tool-like; hard to make look like the phone |
| Idle memory | Rust core alone ~20–40 MB with no window; **+80–150 MB while the window is open** (WebKitGTK) | ~20–40 MB | ~30–60 MB | Same as Tauri | ~30–60 MB |
| Accessibility | The webview's (good: AT-SPI, UIA, NSAccessibility) | Good (AccessKit) | Improving (AccessKit) | The webview's | Limited |
| Maturity for this job | High: many sync and tray apps ship on it | High, smaller community | Medium (COSMIC desktop uses it) | Medium | High, but for tools |

### 2.2 Recommendation: Tauri 2 shell, Leptos frontend, Rust core
- **Desktop plumbing comes for free.** Section 5 (tray, start on login, single instance, notifications) and
  section 8 (bundles for every OS, signed auto-update) are official Tauri plugins and its bundler. With a native
  toolkit, each of those is custom code per OS.
- **The webview's memory cost is avoided when it matters.** A sync app spends almost all its time with no window.
  The window is **destroyed** when closed to the tray, so the background process is only the Rust core
  (target under 50 MB). The webview exists only while the user looks at it.
- **The UI is still Rust.** Leptos (signals, components) compiles to WebAssembly and talks to the core through
  typed Tauri commands and events. Shared request/response types live in one crate used by both sides.
- **The look can match the phone.** Material 3 tokens as CSS variables, Google Sans Flex (OFL) and Material
  Symbols Rounded (Apache 2.0), tonal-spot colour schemes from the `material-colors` crate (a Rust port of
  material-color-utilities).
- **Fallback:** if spike S4 shows WebKitGTK misbehaving on the owner's machine, **Slint** is the alternative.
  Only the UI crate and the shell change; the core crates don't depend on the frontend.

### 2.3 The rest of the stack

| Area | Choice | Why |
| --- | --- | --- |
| Language | Rust, stable toolchain pinned in `rust-toolchain.toml` | The machine has 1.79; `rustup update` before D2 |
| Async | Tokio | What Tauri, reqwest and zbus use |
| HTTP | `reqwest` with rustls, `serde`/`serde_json` | Drive REST v3 by hand, like the phone (no generated Google client) |
| OAuth | `oauth2` crate (PKCE, code exchange, refresh) + a one-shot loopback listener | Installed-app flow (section 3) |
| Token storage | `keyring` crate | Secret Service, macOS Keychain, Windows Credential Manager |
| Local files | `std::fs`, `filetime` (set mtime), `md-5` | |
| File watching | `notify` + `notify-debouncer-full` | inotify, FSEvents, `ReadDirectoryChangesW` |
| Database | SQLite through `rusqlite` (bundled), migrations with `rusqlite_migration` | Synchronous, simple, one transaction per commit; `sqlx` is heavier than needed |
| Settings | A TOML file through `serde`, written atomically | Human-readable, no extra database |
| App folders | `directories` crate | XDG on Linux, Known Folders on Windows, `~/Library` on macOS |
| Logging | `tracing` + `tracing-appender` (rolling files) | |
| Linux desktop services | `zbus` | NetworkManager (metered), logind (sleep), portal settings (theme, accent) |
| Folder picker | `tauri-plugin-dialog` (uses the XDG portal on Linux) | |
| Tests | `cargo test`, `proptest`, `insta` (snapshots), `wiremock` (HTTP), `tempfile` | |
| Quality | `clippy -D warnings`, `rustfmt`, `cargo-deny` (licences, advisories), `cargo-llvm-cov` (coverage) | |

### 2.4 The engine: a Rust port, proved identical to the phone's
The Android engine (`core-sync`) is Kotlin, so a Rust desktop cannot reuse it directly. The options:

| Option | For | Against |
| --- | --- | --- |
| **Port `core-sync` to Rust + a shared conformance suite** | Clean Rust; the phone app is untouched; differences are caught by tests in both CIs | Two implementations to maintain |
| Rewrite the engine in Rust and use it on Android too (UniFFI bindings), retiring the Kotlin engine | One engine in the end | Replaces an engine that is already device-tested; native libraries per Android ABI; a big Android change |
| Run the Kotlin engine as a JVM sidecar process | Reuses the code | Ships a JVM after all; IPC across processes for every file operation |

**Recommendation: port, then guard it with conformance tests.**
1. **Conformance suite (milestone D1, in the Android repo, its own review):** the engine's behaviour is written
   down as data. Each scenario is one JSON file: base snapshot, local and remote state, settings, conflict stamp,
   resolutions → the expected planner result (pause reason, confirmation, or the ordered list of actions). The
   existing Kotlin planner tests (the 3.3 matrix, every 3.9 rule, moves, folders, duplicates, direction,
   resolutions) are exported into this form, and a small Kotlin runner checks them. Separate vector files cover
   `ConflictNamer`, `IgnoreRules`, the temp-path rule and Drive name mapping.
2. **The Android repo is a git submodule** here (`external/driveSync`). The Rust test suite runs every scenario
   file from that checkout against `drivesync-core`. A scenario that passes in Kotlin and fails in Rust (or the
   reverse) fails CI.
3. **Rule changes** start in the Android repo (scenario + Kotlin change), then a submodule bump here brings the
   failing scenario, and the Rust change makes it pass. The Kotlin engine stays the reference.
4. **Executor scenarios** (re-check before write, abort on change during upload, temp → verify → rename,
   checkpointing, error isolation) are ported as Rust tests against Rust fakes, using the same scenario names
   as the Kotlin ones so they can be compared side by side.
5. **Later, optionally:** if keeping two engines becomes a burden, the UniFFI option above can replace the Kotlin
   engine on Android with this crate. Not part of v1.

Size of the port: about 1,900 lines of engine code (planner ~650, executor ~380) and its tests.

---

## 3. Authentication

### 3.1 Flow: installed-app OAuth with loopback redirect and PKCE
1. Bind a one-shot listener on `127.0.0.1:0` (Tokio `TcpListener`, a minimal HTTP response; no web framework).
2. Open the system browser (`tauri-plugin-opener`, which calls `xdg-open` on Linux) at Google's authorization
   endpoint with `client_id`, `redirect_uri=http://127.0.0.1:<port>`, `response_type=code`,
   `scope=openid email https://www.googleapis.com/auth/drive.file`, a PKCE S256 challenge, a random `state`,
   `access_type=offline`, and `prompt=consent` on first sign-in.
3. Accept exactly one request whose `state` matches, answer with a "You can close this tab" page, close the
   listener. A 5-minute timeout or the app's cancel button also closes it.
4. Exchange the code with the PKCE verifier (`oauth2` crate) for an access token, a **refresh token** and an ID
   token (for the e-mail shown in Settings).
5. Access tokens stay in memory. `AuthProvider` (a trait with `access_token()` and `invalidate()`, mirroring the
   phone's interface) refreshes within 2 minutes of expiry. `invalid_grant` becomes `AuthRequired`; pairs pause
   with "Sign in again" (FR-A4). A Drive `401` invalidates the token and retries once, like the phone.
6. Sign-out revokes the refresh token (`https://oauth2.googleapis.com/revoke`, best effort offline), deletes it
   from the keyring and clears app data (FR-A5). Files on either side are never touched.

### 3.2 Google Cloud setup
- A **"Desktop app"** OAuth client, created **in the same Google Cloud project as the Android app's clients**
  (section 3.4 explains why).
- Google issues a client secret for Desktop clients but does not treat it as confidential for installed apps;
  PKCE protects the flow. It is still kept out of git: a git-ignored `.env`-style file (`local.properties` kept
  as the name, for parity with the phone) locally and GitHub Actions secrets in CI, read by `build.rs` into
  compile-time constants (`env!`). Builds without it compile and run; only sign-in fails, with a clear message.
- **The consent screen must be "In production".** In "Testing", Google expires refresh tokens after 7 days.
  `drive.file` is a non-sensitive scope, so production status needs no restricted-scope verification.
- **API quota is per Cloud project**, shared by phone and desktop users.

### 3.3 Token storage
The `keyring` crate: Secret Service on Linux (GNOME Keyring, KWallet ≥ 5.97, KeePassXC), Keychain on macOS,
Credential Manager on Windows. Only the refresh token is stored, under service "Drive Sync" and the Google
account id. With **no keyring** (a minimal window manager), v1 does not remember the sign-in and explains how
to install one; it never writes the token to a plain file (open question 8).

### 3.4 Scopes and the visibility spike (gate for everything else)
Under `drive.file`, Drive shows an app only the files that "the app" created or the user opened with it. Google
identifies "the app" by its **Cloud project**, not by the individual OAuth client, so a Desktop client in the same
project as the Android client **should** see everything the phone created, including the private
`appProperties` tags. Multi-device sync depends on this, so it is proved first.

**Spike S1, milestone D0 (a throwaway Rust binary in `scratch/`, not product code):**
1. Create the Desktop OAuth client in the Android app's Cloud project.
2. Sign in with the loopback flow, `drive.file` only.
3. Query `appProperties has { key='role' and value='root' }`: the phone's "Drive Sync" root must come back.
4. List its children: the phone's pair folders, their `role=pair`/`pairId` tags and the phone's files with
   `md5Checksum` must be visible.
5. Download a phone-uploaded file. Upload a new file from the desktop, then check that the phone app picks it up
   on its next sync.
6. Record the result in `docs/spikes/S1-visibility.md`.

**If S1 fails,** the desktop cannot share folders with the phone under `drive.file`; the fallback is Full Drive
mode (the `drive` scope with the user's own OAuth client), and the plan is re-scoped before D1.

### 3.5 Full Drive access later
The engine reaches Drive only through the `RemoteStore` trait with an `AccessMode`, like the phone. When the
Android Full Drive design lands, the desktop adds a Drive folder browser and a "bring your own OAuth client"
setting (the user pastes a Desktop client id and secret; the same loopback flow runs).

---

## 4. Local side

### 4.1 `FsLocalStore` (implements the `LocalStore` trait)
- **Scan:** a recursive walk with `std::fs::symlink_metadata` (size, mtime in ms, inode on Unix). Symlinks are
  **not followed**; they and special files (sockets, FIFOs, devices) are skipped and listed as "not synced".
- **Unavailable is not empty (rule 1):** a missing root, a root that is no longer a directory, a permission
  error at the root, or an **unmounted volume** (the root's device id changed since the pair was added, or the
  mount point is now empty while the base is not) returns `Snapshot::Unavailable`, so the pair pauses.
- **Lazy MD5** with a 64 KiB buffer, only for files whose size or mtime differs from the base.
- **Downloads (rule 6):** write `.<name>.drivesync-part` in the target folder, `File::sync_all`, verify size and
  MD5, re-check the target, `std::fs::rename` (atomic on the same file system). When the target must be kept, it
  goes to the recycle folder first. Same temp suffix as the phone.
- **Set the local mtime** after a download to Drive's `modifiedTime` (`filetime`), for the user's benefit only;
  the base records the mtime actually stored, and sides are never compared by time (rule 3).
- **Uploads (rule 5):** the `verify_before_commit` callback re-stats the file before the last chunk is sent.
- **Recycle (rule 10):** `.drivesync-recycle/<original path>` at the pair root, " (2)" on clashes, as on the
  phone. Never a permanent delete. The OS trash (`trash` crate) is open question 4.
- **Windows:** a file locked by another program fails that one action and is retried (FR-S9).

### 4.2 Change detection

| Layer | What | Notes |
| --- | --- | --- |
| File watcher | `notify` (recursive) | inotify on Linux, FSEvents on macOS, `ReadDirectoryChangesW` on Windows |
| Debounce + stability | `notify-debouncer-full` + own check | Quiet for 3 s, then re-stat the changed paths; while sizes or mtimes still move, wait again (max 2 min); then sync that pair. The debouncer also stitches rename pairs together |
| Overflow / watch error | `notify` rescan event or registration failure | Full scan of that pair; never treated as a delete |
| Periodic full scan | Every pair | Default every 15 min (5 min–24 h). The safety net, as on the phone |
| Remote poll | Drive | Every 5 min (setting). Full listing at first; the Drive Changes API later, in both engines |
| Other triggers | Resume, network back, app start, "Sync now", settings changed | Section 5 |

- **inotify limit:** one watch per directory; the owner's machine allows 44,166. On failure the pair falls back
  to periodic scans and the folder screen explains how to raise `fs.inotify.max_user_watches`.
- **The engine's own writes** also produce events; echo suppression (rule 2) makes them "unchanged", and events
  for paths the engine wrote in the last few seconds with matching size and mtime are dropped to avoid idle runs.

### 4.3 Ignore rules and names (shared with the phone)
- The ignore list is defined by the phone's `IgnoreRules` and checked by the conformance vectors. D1 adds desktop
  patterns there, harmless on the phone: `.DS_Store`, `Thumbs.db`, `desktop.ini`, `.directory`, `.~lock.*#`,
  `*.swp`, `*.swx`, `.*.kate-swp`, `4913`, `.goutputstream-*`.
- **Names that don't travel** (`: ? " * < > | \`, trailing dots or spaces, Windows reserved names, case-only
  differences, NFD vs NFC on macOS): a shared `NameRules` definition, also expressed as vectors, so both clients
  reject the same names before writing (per-file failure, never a silent rename). The stored name-mapping layer
  (PRD 6.2) comes later, for both clients at once.

---

## 5. Background behaviour

### 5.1 Sync service
`drivesync-service` runs inside the Tauri process on the Tokio runtime and ports the phone's `PairSyncRunner` and
`SyncCoordinator` logic:
- **One run per pair at a time** (a per-pair async mutex plus single-flight: a trigger during a run means "run
  again afterwards"), **at most 2 pairs at once** (setting), round-robin across pairs.
- Error mapping identical to the phone: revoked sign-in or full Drive → needs attention + notification; network
  or server errors → quiet retry with backoff (1 min doubling to 30 min, with jitter); per-file failures → ERROR
  and a "will be retried" notification.
- Global pause (tray: "Pause for 1 hour" / "until I resume") and per-pair pause; mass-delete confirmation,
  "Sync now" and per-file conflict answers as on the phone.
- The service never depends on the UI: it runs the same with the window open, closed or never opened.

### 5.2 Tray
- Tauri's tray (`tray-icon` feature): status icon (idle, syncing, paused, attention) and a menu: status line,
  **Sync now**, **Pause/Resume**, **Open Drive Sync**, **Open the Drive folder in the browser**, **Quit**.
- On Linux it uses Ayatana AppIndicator (StatusNotifierItem), which Cinnamon, KDE and XFCE show; plain GNOME
  needs the AppIndicator extension. Without a tray host the app keeps working and closing the window minimises it.

### 5.3 Window lifecycle and memory
- Closing the window **destroys** it (and with it the WebKit processes) while the app keeps running in the tray
  (Tauri's `ExitRequested` is prevented). Reopening builds a fresh window; UI state comes from the core.
- `--background` (used at login) starts with no window at all.
- **Quit** cancels transfers (each action is checkpointed), closes the database and exits.
- **Spike S4** measures idle memory with no window and with the window open on the owner's machine.

### 5.4 Start on login
`tauri-plugin-autostart`: an XDG autostart `.desktop` entry on Linux, a LaunchAgent on macOS, the `Run` registry
key on Windows, launched with `--background`. Offered during onboarding (on by default), toggled in Settings.

### 5.5 Single instance
`tauri-plugin-single-instance`: a second launch hands its arguments to the running instance (show the window,
or `--sync-now`) and exits.

### 5.6 Network, metered connections, sleep and resume
- **Network and metered (Linux):** NetworkManager over D-Bus (`zbus`): `StateChanged` starts a catch-up run when
  the network comes back; `Metered` (yes / guess-yes) pauses background syncs when "Pause on metered
  connections" is on. "Sync now" ignores it, as on the phone. Windows (`ConnectionCost` through the `windows`
  crate) and macOS (`NWPath`) come with those platforms; the setting is hidden until then.
- **Sleep (Linux):** logind's `PrepareForSleep` signal with a short "delay" inhibitor lock: cancel transfers
  cleanly, release. **Resume:** reconnect and run a catch-up. A portable fallback for every OS: a 30-second
  ticker that notices the wall clock jumping ahead of the monotonic clock.
- **Battery (Linux):** UPower's `OnBattery` and the display device's charge: below 20 % (or the OS's own "low"
  warning) and not charging, background syncs wait when "Pause when the battery is low" is on (default on).
  "Sync now" still runs.
- **Timed pauses** end at a wall-clock time ("Paused until 15:30"), so a pause that spans a suspend still ends
  when it says.

### 5.7 Notifications
`tauri-plugin-notification` (the freedesktop notification service on Linux, toasts on Windows, Notification
Center on macOS). As on the phone, **notify only on a change**; categories: needs attention, conflicts, errors,
optional summary.

---

## 6. Storage and logging

### 6.1 Where things live (`directories` crate)

| What | Linux (XDG) | Windows | macOS |
| --- | --- | --- | --- |
| Database | `~/.local/share/drive-sync/drivesync.db` | `%LOCALAPPDATA%\Drive Sync\` | `~/Library/Application Support/Drive Sync/` |
| Settings | `~/.config/drive-sync/settings.toml` | `%APPDATA%\Drive Sync\` | `~/Library/Application Support/Drive Sync/` |
| Logs | `~/.local/state/drive-sync/logs/` | `%LOCALAPPDATA%\Drive Sync\logs\` | `~/Library/Logs/Drive Sync/` |
| Cache | `~/.cache/drive-sync/` | `%LOCALAPPDATA%\Drive Sync\cache\` | `~/Library/Caches/Drive Sync/` |
| Refresh token | Keyring | Credential Manager | Keychain |

(The `XDG_*` variables are honoured.) `DRIVESYNC_HOME` overrides everything for tests and portable use. Files are
created owner-only on Unix.

### 6.2 Database: SQLite through `rusqlite`
- Tables mirror the phone's schema: `pairs` (settings, status, `has_base`, plus the local path and the root's
  device id), `base_entries`, `activity`, `conflicts`, `skipped`. Keeping the same shape keeps the two apps easy
  to compare and debug.
- `BaseStore::commit` applies one action's updates **in one transaction** (rule 2).
- WAL mode; the database lives on the async side behind a dedicated blocking thread (`spawn_blocking`).
- Migrations with `rusqlite_migration`, tested from every past version.

### 6.3 Settings
`settings.toml`, the same keys and defaults as the phone where they mean the same (sync interval, device name for
conflict copies (default: host name), log retention, theme, accent), plus start on login, keep running when
closed, pause on metered, remote poll interval, update check. Written to a temp file and renamed.

### 6.4 Logging
`tracing` with a rolling file (5 × 10 MB) and stderr in development. **Never** file contents, tokens or
`Authorization` headers. **"Export logs"** zips logs and the activity log, with optional path redaction (FR-M2).

---

## 7. UI (Leptos in the Tauri window)

### 7.1 Shell
- **Sidebar** (icon rail when narrow): Folders, Conflicts (badge), Activity, Settings; account and global status
  at the bottom.
- **Folders is list-detail:** list on the left, the selected folder's detail on the right; one pane under ~800 px.
- Default window 1000 × 680, minimum 720 × 480; size and position remembered (`tauri-plugin-window-state`).
  Native window decorations on Linux.
- **Keyboard:** `Ctrl+N` add folder, `Ctrl+R`/`F5` sync now, `Ctrl+,` settings, `Ctrl+1…4` sections, `Ctrl+Q` quit.
- **Theme:** system/light/dark, 8 accents with tonal-spot schemes (`material-colors`), pure-black option. On
  Linux, follow the portal's `color-scheme` and, where available, `accent-color`.
- **Components:** a small Material 3 component set in Leptos + CSS (buttons, toggle-button groups, switches,
  connected settings groups, cards, chips, progress, dialogs, tables), using the phone's design tokens.
- **Talking to the core:** typed commands (`list_pairs`, `add_pair`, `sync_now`, `answer_conflict`, …) and an
  event stream (`pair_status`, `progress`, `activity_added`). Types come from `drivesync-ipc`, compiled for both
  WebAssembly and native, so a mismatch is a compile error.
- No remote content is ever loaded in the webview; a strict Content Security Policy and Tauri capabilities
  limit the frontend to the app's own commands.

### 7.2 Screens

| Screen | Phone equivalent | Desktop adaptation |
| --- | --- | --- |
| **Onboarding / sign-in** | Onboarding | Welcome → "Sign in with Google" opens the browser, "Waiting for the browser…" with cancel → finds or creates the Drive Sync root → start on login, keep running when closed, notifications. Says plainly that only files made by Drive Sync (on any device) are visible |
| **Folders (list)** | Home | Rows with status chip, last sync, progress ("3 / 182 files"), local and Drive paths. Add folder, Sync all. Drop a folder on the window to add it |
| **Add folder** | Add-folder wizard | Dialog: pick a folder (portal picker) **or** link an existing Drive Sync folder (default when names match) → name → direction and options → review (file counts on both sides). Blocks overlapping folders (FR-P7), the home folder itself and system folders |
| **Folder detail** | Pair detail | Status and fixes (try again, choose the folder again, recreate the Drive folder, confirm deletes, restore instead of deleting), activity, settings, pause, remove; **Show in file manager**, **Open in Google Drive** |
| **Files** | Files screen | Sortable tree/table with each file's sync state; right-click: show in file manager, open in Drive |
| **Conflicts** | Conflicts | Per-file answers: keep this computer's, keep Drive's, keep both |
| **Activity** | Activity | Filterable, searchable timeline; export |
| **Settings** | Settings | Account, sign-out, intervals, metered rule, start on login, keep running, notifications, device name, theme, logs, update check, about and licences |
| **Tray menu** | Notification / tile | Section 5.2 |

Every screen has empty, loading and error states. View logic that holds decisions (state mapping, validation)
is plain Rust in the shared crates and unit-tested; components stay thin.

---

## 8. Packaging, updates and CI

### 8.1 Linux (v1)
Tauri's bundler builds all of these from one config:

| Format | Notes |
| --- | --- |
| **AppImage** (first) | Self-contained; supports the signed in-app updater |
| **deb** (first) | Depends on the distribution's WebKitGTK 4.1, AppIndicator and libsecret (already installed on the owner's Mint) |
| rpm | Same, for Fedora/openSUSE |
| Flatpak | Later, through a Flathub manifest; tray, autostart and file access go through portals |

`packaging/linux/` holds the AppStream metainfo and icons; the bundler generates the `.desktop` entry from the
config. **Build on Ubuntu 22.04** (the oldest base to support, same as Mint 21) so the glibc and WebKitGTK
versions fit.

### 8.2 Windows (later)
MSI (WiX) or NSIS installer from the same bundler; WebView2 is part of Windows 10/11 (the installer bootstraps
it if missing). **Signing:** SignPath Foundation's free open-source code signing, applied in the release workflow;
unsigned builds trigger SmartScreen warnings.

### 8.3 macOS (later)
`.app` + DMG from the bundler; Apple Silicon and Intel as one universal binary. **Signing and notarization**
need an Apple Developer ID; the bundler drives `codesign` and `notarytool`. Without it, users approve the app in
System Settings on first launch.

### 8.4 Updates
`tauri-plugin-updater`: checks a `latest.json` published with each GitHub Release, once a day. Every update
artifact is **signed with the Tauri update key** (minisign-style Ed25519) and verified by the app before
installing; the private key lives only in GitHub Actions secrets.
- AppImage, Windows installers, macOS `.app`: download, verify, install, restart.
- deb/rpm: notify only, with a link.
- The update check is the only network call that does not go to Google, so it is **disclosed in onboarding and
  can be turned off** (open question 5).

### 8.5 GitHub Actions
- **`ci.yml`** on pushes to `main` and pull requests: checkout with submodules, the pinned Rust toolchain,
  `Swatinem/rust-cache`, then `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`
  (including the conformance suite), `cargo deny check`, coverage with `cargo-llvm-cov` (≥ 70 % on the core
  crates), and a WebAssembly build of the UI (`trunk build`). Ubuntu 22.04 first; Windows and macOS jobs for the
  local-store tests come with those platforms.
- **`release.yml`** on tags `v*`: `tauri-apps/tauri-action` per OS (no cross-building), signed update artifacts,
  `SHA256SUMS`, a **draft** GitHub Release for review. Secrets: the Desktop client id and secret, the update
  signing key; later SignPath and Apple credentials.
- All actions **pinned to a commit SHA**; Renovate or Dependabot keeps actions and crates current; the submodule
  bump is a normal pull request.

---

## 9. What Windows and macOS need (summary)

| Area | Windows | macOS |
| --- | --- | --- |
| Webview | WebView2 (built in) | WKWebView (built in) |
| Packaging | MSI or NSIS | `.app` + DMG |
| Signing | SignPath Foundation (free for OSS) | Developer ID + notarization (paid) |
| Tray, autostart, single instance, notifications, updater | Tauri plugins | Tauri plugins |
| Token store | Credential Manager (`keyring`) | Keychain (`keyring`) |
| File watching | `ReadDirectoryChangesW` (`notify`) | FSEvents (`notify`) |
| Metered | `ConnectionCost` (`windows` crate) | `NWPath` (`objc2` bindings) |
| Sleep/resume | `WM_POWERBROADCAST` or the clock-jump fallback | `NSWorkspace` notifications or the fallback |
| File names | Reserved names, forbidden characters, case-insensitive | NFD normalisation, case-insensitive by default |
| Locked files | Common (Office): per-file retry | Rare |
| CI | `windows-latest` | `macos-15` |

None of this touches the engine.

---

## 10. Repository layout (Cargo workspace)

```
driveSync-desktop/
├── Cargo.toml                 Workspace (added in D2)
├── rust-toolchain.toml        Pinned stable toolchain (D2)
├── crates/
│   ├── drivesync-core/        The engine: models, planner, executor, engine, store traits;
│   │                          fakes behind a `testing` feature; conformance runner in tests/
│   ├── drivesync-drive/       Drive REST v3 client, resumable upload, DriveRemoteStore, Drive Sync folders
│   ├── drivesync-auth/        Loopback + PKCE sign-in, token refresh, keyring, AuthProvider
│   ├── drivesync-local/       FsLocalStore, watcher, debounce and stability check, unmounted-volume check
│   ├── drivesync-db/          SQLite schema and migrations, BaseStore, repositories, settings, app folders
│   ├── drivesync-service/     Scheduler, triggers, per-pair runner, error mapping, notifications trait
│   ├── drivesync-platform/    OS integration Tauri lacks: NetworkManager/metered, logind sleep, portal theme,
│   │                          reveal in file manager (linux/, windows/, macos/ modules)
│   └── drivesync-ipc/         Command and event types shared by the core and the UI (native + wasm)
├── app/
│   ├── src-tauri/             Tauri shell: main, tray, plugins, commands bridging the UI to the service
│   └── ui/                    Leptos frontend (built with Trunk): components, screens, CSS tokens, fonts, icons
├── packaging/
│   ├── linux/                 AppStream metainfo, icons
│   ├── windows/               Installer resources, signing config
│   └── macos/                 Entitlements, DMG resources
├── scripts/                   Developer and release helper scripts
├── external/                  The Android repository as a git submodule (D2): conformance scenarios
├── docs/
│   ├── PLAN.md                This plan
│   └── spikes/                Spike results (D0)
└── .github/workflows/         ci.yml (D2), release.yml (D9)
```

Crate dependencies (arrows point at what a crate uses):

```
app/src-tauri ──► drivesync-service ──► drivesync-db ─────► drivesync-core
      │                  ├────────────► drivesync-local ──► drivesync-core
      │                  ├────────────► drivesync-drive ──► drivesync-core, drivesync-auth
      │                  └────────────► drivesync-platform
      └──► drivesync-ipc ◄── app/ui (wasm)
```

`drivesync-core` has **no I/O dependencies**: no Tokio runtime, no HTTP, no file system (only `async` traits),
like the phone's pure `core-sync`. Names are placeholders until the app identity is settled (open question 7).

---

## 11. Test strategy
- **Engine:** every conformance scenario from the Android repo, plus ported executor scenarios against
  in-memory fakes (crash injection, re-check, abort-on-change, error isolation), plus `proptest` properties:
  a run without a base never deletes; an unavailable side never produces deletes; running a completed plan
  again is a no-op (convergence); no action order deletes before copying.
- **`drivesync-local`:** real temporary folders: the `LocalStore` contract (same cases as the phone's suite),
  symlinks, unreadable files, unmounted volume, crash mid-download (temp left → cleaned next run, nothing
  half-written visible); Windows/macOS runners later for case-insensitive and NFD file systems.
- **Watcher:** real file-system tests with generous timeouts: create/modify/rename/delete, editor-style atomic
  saves, overflow → full scan, the engine's own writes don't trigger runs.
- **`drivesync-auth`:** the loopback flow against `wiremock` (state mismatch, timeout, cancel, `invalid_grant`,
  revoke), PKCE vectors, refresh timing; keyring behind a trait with an in-memory fake.
- **`drivesync-drive`:** `wiremock` scenarios for pagination, resumable upload recovery, 401/403/429/5xx backoff,
  quota exceeded, and engine runs over HTTP (as the phone's `DriveSyncEngineTest` does).
- **`drivesync-db`:** in-memory SQLite, migrations, the single-transaction commit.
- **`drivesync-service`:** Tokio paused time (`tokio::time::pause`): debounce, single-flight, concurrency limit,
  backoff, pause/resume, metered rule, resume catch-up.
- **UI:** view-state functions unit-tested in Rust; components with `wasm-bindgen-test` in a headless browser;
  screenshots of each screen in light and dark later (WebDriver through `tauri-driver`).
- **Manual multi-device checklist** (`docs/desktop-testing.md`, written in D10): phone and desktop on one folder,
  edits both ways, simultaneous edit → keep-both, renames and moves both ways, Drive trash → local recycle,
  unplugged USB drive → pause with no deletes, sleep mid-transfer, network drop, sign-out, a 50,000-file folder,
  a 5 GB file.
- **Coverage** ≥ 70 % on the core crates (`cargo-llvm-cov`); OS adapters are verified manually.

---

## 12. Build order

Each milestone is one small, reviewable change: build, run tests, summarise, stop for review. Rust builds are
memory-hungry, so on the owner's 5.7 GB machine builds run with `CARGO_BUILD_JOBS=2` and reduced debug info.

| # | Milestone | Done when |
| --- | --- | --- |
| **D0** | **Spikes** (throwaway code in `scratch/`, git-ignored; results in `docs/spikes/`): **S1** `drive.file` visibility across clients in one Cloud project (gate); **S2** loopback + PKCE sign-in and keyring on Mint; **S3** Tauri tray on Cinnamon; **S4** idle memory with and without the window, and WebKitGTK behaviour; **S5** `notify` with real editors and the inotify limit | Each spike has a written result; S1 passed or the plan is re-scoped |
| **D1** | **Conformance suite** (in the Android repo, its own review): the scenario JSON format, existing planner tests exported to it, vectors for conflict names, ignore rules and names, a Kotlin runner; desktop ignore patterns and `NameRules` added to `core-sync` | Android CI green and running the scenarios |
| **D2** | **Workspace skeleton:** toolchain update and pin, `Cargo.toml` workspace, empty crates, submodule, Tauri + Leptos hello window, `ci.yml` | `cargo test` and CI green; the window opens |
| **D3** | **`drivesync-core`, part 1:** models, planner, conflict namer, ignore rules; conformance runner passing every planner scenario | All scenarios pass; coverage ≥ 70 % |
| **D4** | **`drivesync-core`, part 2:** store traits, fakes, executor, engine; ported executor scenarios; property tests | Tests green |
| **D5** | **`drivesync-local`:** `FsLocalStore` on real folders; engine scenarios with real folders + fake Drive | Tests green |
| **D6** | **`drivesync-auth` + `drivesync-drive`** and a headless **`drivesync-cli sync-once`** debug command | One real folder syncs both ways with the phone, from the command line |
| **D7** | **`drivesync-db`:** schema, migrations, `BaseStore`, repositories, settings, app folders, logging | Tests green |
| **D8** | **`drivesync-service`:** scheduler, watcher triggers, periodic scans, remote polling, backoff, error mapping | Paused-time tests green; the headless app keeps a folder in sync |
| **D9** | **Shell and platform (Linux):** tray, autostart, single instance, notifications, metered, sleep, folder picker, reveal in file manager | Each works on Mint (manual checklist) |
| **D10** | **UI**, in three parts: (a) tokens, components, shell, onboarding; (b) folders list/detail/add/Files; (c) conflicts, activity, settings | Every screen reviewed with screenshots |
| **D11** | **Linux packaging and release:** AppImage + deb, metainfo, icons, `release.yml`, signed updates | A draft GitHub Release installs and updates on a clean Mint VM |
| **D12** | **Real-world testing round** with the phone (`docs/desktop-testing.md`), fixes | Checklist done, no data-loss bugs |
| D13 | Windows support (section 9) | Installer works; tests green on a Windows runner |
| D14 | macOS support (section 9) | Notarized DMG (if a Developer ID is available) |

---

## 13. Risks

| # | Risk | Mitigation |
| --- | --- | --- |
| R1 | A Desktop OAuth client can't see the phone's files under `drive.file` | Spike S1 first; fallback is Full Drive mode with the user's own client |
| R2 | **The Rust engine and the Kotlin engine drift apart** (different plans, conflict names, ignore rules) and the two devices fight over files | Conformance scenarios run in both CIs; rule changes start in the Android repo as a scenario; property tests; the multi-device checklist |
| R3 | The port takes longer than expected (~1,900 lines of subtle logic) | The engine is ported before anything else and gated by the scenarios; UI and packaging are cheap with Tauri |
| R4 | WebKitGTK memory or rendering quirks on Linux | The window is destroyed when hidden; spike S4; Slint as the fallback UI |
| R5 | Linux tray fragmentation (plain GNOME shows no tray) | AppIndicator works on Cinnamon/KDE/XFCE; the app works without a tray |
| R6 | No Secret Service on some desktops | Clear message; open question 8 |
| R7 | Names valid on Linux but not on Android/Windows | Shared `NameRules` vectors; per-file failure, never a silent rename |
| R8 | inotify watch limit on huge trees | Fallback to periodic scans with an explanation |
| R9 | An unmounted USB/network drive looks empty | Device-id and empty-mount-point checks → pause (rule 1) |
| R10 | Consent screen left in "Testing" → refresh tokens expire after 7 days | Publish to production before the first release |
| R11 | Drive API quota shared per Cloud project by all phone and desktop users | Backoff, partial fields, a 5-minute minimum remote poll, the Changes API later |
| R12 | Multi-GB transfers restart from zero after a kill | Persist resumable upload sessions (also a known gap on the phone) |
| R13 | A malicious update | Signed update artifacts verified by the app; key only in CI secrets; draft releases reviewed |
| R14 | Rust builds exhaust the 5.7 GB machine | Two build jobs, reduced debug info, `cargo check` while iterating, release builds in CI |

---

## 14. Open questions for the owner

1. **Stack:** approve Tauri 2 + Leptos with a Rust core (Slint as the fallback)?
2. **Engine:** approve porting `core-sync` to Rust with a conformance suite added to the Android repo (D1)? Or,
   instead, write the engine once in Rust and later use it on Android too (UniFFI), retiring the Kotlin engine?
3. **Cloud project:** may the Desktop OAuth client be created in the same Google Cloud project as the Android
   clients (required for S1)? Is the consent screen already "In production"?
4. **Local deletes:** keep the per-folder `.drivesync-recycle` folder (same as the phone), or use the desktop's
   trash?
5. **Update check:** on by default (disclosed in onboarding), or off by default?
6. **Linux formats:** AppImage + deb first, rpm and Flatpak later?
7. **App identity:** the reverse-DNS app id (for the `.desktop` file, AppStream, a future Flathub listing) and
   the crate names. A Flathub id must match a domain or code-hosting account the owner controls.
8. **No keyring:** don't remember the sign-in (v1 plan), or offer a passphrase-encrypted token file?
9. **After Linux:** Windows or macOS first, and is a paid Apple Developer ID wanted?
10. **Full Drive access:** keep desktop v1 on `drive.file` and follow the Android design later?
11. **License:** the Android repository has no license file yet; the desktop should use the same one. Which?
