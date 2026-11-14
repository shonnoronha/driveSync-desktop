# Drive Sync for desktop: plan

*Version 0.1 (draft for review) · 2026-11-15 · Status: nothing built yet*

This is the plan for a desktop client of Drive Sync. It is written to be reviewed first and built later, in small
milestones (section 12). Section numbers like "PRD 3.9" refer to the Android app's requirements document
(`docs/PRD.md` in the Android repository).

---

## 1. Goal and scope

### 1.1 What it does
- **Two-way sync** between folders on the computer and folders in Google Drive.
- **Same Drive folders as the phone.** The Drive side is the same "Drive Sync" root that the Android app creates
  (PRD 3.8), found by its private `appProperties` tags (`role=root`, `role=pair`, `pairId=<uuid>`, PRD 3.10).
- **Multi-device works with the phone.** A file saved on the phone reaches the computer through Drive, and back.
  Both clients run the same sync engine, so they agree on conflicts, conflict-copy names, temp files and the
  recycle folder.
- **The same safety rules** as the phone (PRD 3.9), enforced by the same code, not by a second implementation.
- **Per-folder settings** that match the phone: direction (two-way, upload-only, download-only), conflict policy
  (keep both by default), mirror deletions, mass-delete guard.

### 1.2 v1 platform
- **Linux, x86_64,** tested on the owner's machine: Linux Mint 21.3, Cinnamon, X11. That desktop has a
  StatusNotifierItem host (tray), the Secret Service (keyring), the notification service and the XDG desktop
  portal, so every v1 feature has a native path on it.
- The plan keeps the code portable, so **Windows and macOS are packaging and OS-integration work, not a rewrite**.
  Section 9 lists exactly what each needs.

### 1.3 Not in v1
- **Full Drive access.** v1 uses the `drive.file` scope, like the phone. The Android app's planned Full Drive mode
  (`AccessMode.FULL_DRIVE`) is being designed separately; the desktop follows it when it lands (section 4.5).
- **Multiple Google accounts, shared drives, "Shared with me", Google Docs export** (same as the phone).
- **File-manager integration** (Nemo/Nautilus emblems, context menus). Candidate for later.
- **On-demand ("virtual") files.** Every synced file is a real local file.
- **Linux arm64, Flatpak, Windows and macOS builds.** Planned (section 9), not in the first release.

---

## 2. Tech stack decision

### 2.1 Options compared

| | **Compose Multiplatform Desktop (Kotlin/JVM)** | **Flutter UI + Rust backend** | Tauri/Electron + web UI |
| --- | --- | --- | --- |
| Sync engine | **Reuses `core-sync` as is.** Same code, same tests, one source of truth for the safety rules | Engine rewritten in Rust or Dart. Two engines that must agree byte for byte on conflict names, temp names and rules | Rewrite in Rust or TypeScript; same problem |
| Drive client | Reuses the JVM part of `core-drive` (OkHttp, Retrofit, resumable upload, `DriveSyncFolders`) | Rewrite | Rewrite |
| UI skills | Same Compose + Material 3 the Android app already uses; screens and components can be ported closely | New language and framework | New language and framework |
| Binary size | 80–120 MB with a jlink-trimmed JVM | 30–60 MB | Tauri small; Electron 150 MB+ |
| Idle memory | **Highest risk:** a JVM tray app idles at ~150–250 MB unless tuned (section 5.8) | ~60–120 MB | Tauri moderate; Electron high |
| Native integration | Through Java APIs, D-Bus (dbus-java) and JNA; no native code to compile | FFI plugins, native code per OS | Plugins |
| Packaging | jpackage via the Compose Gradle plugin: deb, rpm, msi, dmg, plus an app image for AppImage | `flutter build` + custom scripts per format | Mature bundlers |
| Mobile code sharing | Kotlin everywhere | Would only pay off if the phone app were Flutter too | None |

### 2.2 Recommendation: Compose Multiplatform Desktop on the JVM
The deciding factor is **one sync engine**. `core-sync` is the part where a bug loses data, and it already has
exhaustive tests for every row of the decision matrix and every safety rule. A second engine in another language
would double that risk and drift over time. The cost of the JVM is memory and package size; section 5.8 has the
plan to keep idle memory in check, and milestone D0 measures it before any UI work.

What the stack looks like:
- **Kotlin** (same version as the Android repo), **JDK 21** to build, and a **jlink-trimmed JDK 21 runtime**
  bundled with the app.
- **Compose Multiplatform** for Desktop, **Material 3** (the multiplatform build), multiplatform **Navigation**
  and **ViewModel** (`org.jetbrains.androidx.*`), so screens follow the same MVVM + StateFlow pattern as the phone.
- **Coroutines/Flow**, **kotlinx.serialization**, **OkHttp + Retrofit** (shared with `core-drive`).
- **Room (multiplatform, JVM target) with the bundled SQLite driver** and **DataStore (preferences-core)**
  for storage (section 6).
- **Manual dependency injection** (one `AppGraph` that wires everything). Hilt is Android-only, and the app is
  small enough not to need a DI framework. Shared code keeps its `javax.inject` annotations, which are harmless.
- **dbus-java** for Linux desktop services, **JNA** where a native call is needed on Windows/macOS.
- **Gradle Kotlin DSL, version catalog, convention plugins in `build-logic/`**, Detekt, ktlint, Kover,
  JUnit 6, MockK, Turbine, MockWebServer: the same tooling as the Android repo.

Patterns adopted from established cross-platform desktop apps:
- A shared core with thin per-OS adapters, and OS code kept in its own place (`core-platform/linux|windows|macos`).
- Linux packaging files kept in the repo: a `.desktop` entry, AppStream metainfo and hicolor icons, used by
  every Linux format.
- An AppImage built with a **pinned `appimagetool` checked against a SHA-256 sum**, plus a deb, from one script.
- On Windows, an installer **and** a portable zip; free open-source code signing through SignPath Foundation.
- The **XDG desktop portal** for the folder picker (and for the theme on Linux).
- An **in-app updater** that checks GitHub Releases, with its own tests.
- A desktop CI workflow that runs on pull requests touching desktop paths, with **actions pinned by commit SHA**,
  and a release workflow on version tags.
- A **sidebar** for navigation on wide windows, keyboard shortcuts for common actions, and Material 3
  Expressive styling that matches the phone app.

### 2.3 How `core-sync` is shared

| Option | For | Against |
| --- | --- | --- |
| Published Maven artifact (Maven Central or GitHub Packages) | Clean versioning; standard | Release ceremony for every engine change; GitHub Packages needs a token even for public reads; Maven Central needs signing and namespace setup |
| **Git submodule + Gradle composite build** | No publishing; the desktop pins an exact engine commit; one source of truth | Submodule workflow; the included build must not drag in the Android Gradle Plugin |
| Composite build of a sibling checkout (no submodule) | Simplest locally | Not reproducible in CI; nothing pins the version |
| Copy the code | Nothing to set up | Two sources of truth: rejected |
| Monorepo (desktop inside the Android repo) | Simplest of all | The owner wants a separate repository |

**Recommendation: git submodule + composite build of a JVM-only `shared` build.**

1. **One change in the Android repo first (milestone D1):**
   - Move `core-sync` into a self-contained Gradle build at `shared/` in the Android repository, with its own
     `settings.gradle.kts` and **no Android Gradle Plugin**. The Android root build uses it with
     `includeBuild("shared")`, so nothing changes for the phone app.
   - Split `core-drive`: the pure-JVM parts (`api/`, `http/`, `store/`, `folders/`, `auth/AuthProvider`) move to a
     JVM module `shared/core-drive`; the Google Play services auth (`auth/google`) and the Hilt module stay in an
     Android module (`core-drive-android`).
   - Move the test helpers that both clients need into `testFixtures`: `FakeRemoteStore`, `FakeLocalStore`,
     `InMemoryBaseStore`, the HTTP `FakeDriveServer`, and a new **`LocalStore` contract test suite** that every
     `LocalStore` implementation (SAF on the phone, `java.nio` on the desktop) must pass.
   - Desktop-relevant rules that belong to the engine go into `core-sync`, so both clients follow them
     (section 4.3: desktop ignore patterns; portable-name rules).
2. **In this repo:** the Android repository is a git submodule at `external/driveSync`, and
   `settings.gradle.kts` does `includeBuild("external/driveSync/shared")`. Gradle substitutes the
   `io.github.drivesync:core-sync` and `:core-drive` dependencies with the included projects.
3. **Updating the engine** is a submodule bump in a pull request, so CI tests the desktop against the new engine
   before it lands. The engine's own tests keep running in the Android repo's CI.
4. **Later, optionally:** if others want to use the engine, publish the same `shared` build to Maven Central.
   Nothing in the desktop changes except the dependency source.

Not shared at first: `core-data` (Room entities, repositories) and `core-work` (`PairSyncRunner`,
`SyncCoordinator`). They depend on Android modules and Hilt today. The desktop ports their logic (section 5.1),
using the **same Room schema** so that a later step can move entities, DAOs and the coordinator into `shared/`
as well. That move is a follow-up, not a v1 requirement: the data-safety rules all live in `core-sync`.

---

## 3. Authentication

### 3.1 Flow: installed-app OAuth with loopback redirect and PKCE
1. The app starts a one-shot HTTP listener on `127.0.0.1` on a random free port (the JDK's built-in
   `com.sun.net.httpserver.HttpServer`; no extra library).
2. It opens the system browser (`xdg-open` on Linux, `java.awt.Desktop.browse` elsewhere) at Google's
   authorization endpoint with:
   `client_id`, `redirect_uri=http://127.0.0.1:<port>`, `response_type=code`,
   `scope=openid email https://www.googleapis.com/auth/drive.file`, `code_challenge` (S256),
   `code_challenge_method=S256`, a random `state`, `access_type=offline`, `prompt=consent` on first sign-in.
3. The listener accepts exactly one request whose `state` matches, shows a "You can close this tab" page, and
   shuts down. A timeout (5 minutes) or a cancel button in the app also closes it.
4. The app exchanges the code at `https://oauth2.googleapis.com/token` with the PKCE `code_verifier`, gets an
   access token, a **refresh token** and an ID token (for the e-mail shown in Settings).
5. Access tokens live in memory only. `DesktopAuthProvider` implements the shared `AuthProvider` interface:
   `accessToken()` refreshes when the token is within 2 minutes of expiry; `invalidate()` drops it, so the
   shared 401 handling in `core-drive` works unchanged. `invalid_grant` on refresh becomes
   `AuthRequiredException`, and the pairs pause with "Sign in again" (FR-A4).
6. Sign-out revokes the refresh token at `https://oauth2.googleapis.com/revoke` (best effort offline), deletes
   it from the keyring, and clears app data (FR-A5). Local files and Drive files are never touched.

Written by hand on OkHttp (about 200 lines plus tests against MockWebServer), not with the Google API Java
client, matching the Android repo's choice.

### 3.2 Google Cloud setup
- **Client type: "Desktop app"** OAuth client, created **in the same Google Cloud project as the Android app's
  clients**. This is what lets the desktop see the phone's files (section 3.4).
- Google issues a client secret for Desktop clients but documents that it is not treated as confidential for
  installed apps; PKCE is what protects the flow. It is still kept out of git: `local.properties` locally
  (`drivesync.desktopClientId`, `drivesync.desktopClientSecret`), GitHub Actions secrets in CI, and generated
  into a build-time `BuildConfig`-style Kotlin object. Builds without it compile and run; only sign-in fails,
  with a clear message.
- **Consent screen publishing status must be "In production".** In "Testing", Google expires refresh tokens after
  7 days, which would force a re-sign-in every week. `drive.file` is a non-sensitive scope, so production status
  needs no restricted-scope verification (open question 2).
- **API quota is per Cloud project**, shared by phone and desktop users. Fine at this scale; noted as a risk.

### 3.3 Token storage

| OS | Store | How |
| --- | --- | --- |
| Linux | Secret Service (GNOME Keyring, KWallet ≥ 5.97, KeePassXC) | `java-keyring` library (D-Bus Secret Service), or a direct dbus-java call |
| macOS | Keychain | `java-keyring` (Security framework through JNA) |
| Windows | Credential Manager | `java-keyring` (`CredWrite`/`CredRead` through JNA) |

- Only the refresh token is stored, under service "Drive Sync", account = the Google account id.
- **No keyring available** (a minimal window manager without a Secret Service): v1 refuses to remember the
  sign-in and explains how to install one. Writing the token to a plain file is not offered. An encrypted-file
  fallback is an open question (8).

### 3.4 Scopes and the visibility spike (gate for everything else)
Under `drive.file`, Drive shows an app only the files that "the app" created or that the user opened with it.
Google identifies "the app" by its **Cloud project**, not by the individual OAuth client, so a Desktop client in
the same project as the Android client **should** see everything the phone created, including the private
`appProperties` tags. This is the whole basis of multi-device sync and must be proved before anything depends on
it.

**Spike S1, milestone D0 (a throwaway script, not product code):**
1. Create the Desktop OAuth client in the Android app's Cloud project.
2. Sign in with the loopback flow, `drive.file` only.
3. Query `appProperties has { key='role' and value='root' }`: the phone's "Drive Sync" root must come back.
4. List its children: the phone's pair folders and their `role=pair`/`pairId` tags must be visible; the files the
   phone uploaded must list with `md5Checksum`.
5. Download one phone-uploaded file. Upload a new file into a pair folder from the desktop, then check that the
   phone app picks it up on its next sync (and does not see a file added through the Drive website, which
   confirms the expected limit).
6. Record the result in `docs/spikes/S1-visibility.md`.

**If S1 fails:** the desktop cannot share folders with the phone under `drive.file`. The fallback is the
Full Drive mode (`drive` scope with the user's own OAuth client, which the Android app is planning anyway). The
plan is then re-scoped before milestone D1.

### 3.5 Full Drive access later
The engine already reaches Drive only through `RemoteStore` with an `AccessMode`. When the Android app's Full
Drive mode is designed, the desktop follows it with the same rules: a Drive folder browser in Add folder, the full
`drive` scope, and a "bring your own OAuth client" option. On the desktop that last part is simpler than on a
phone: the user pastes the id and secret of a Desktop client they created, and the same loopback flow runs.

---

## 4. Local side

### 4.1 `NioLocalStore` (implements the shared `LocalStore`)
Built on `java.nio.file`, one instance per pair, rooted at the pair's folder.

- **Scan:** `Files.walkFileTree` with `BasicFileAttributes` (size, mtime in ms, file key). Symlinks are **not
  followed**; they are skipped and listed in the Files screen as "not synced". Special files (sockets, FIFOs,
  devices) are skipped the same way.
- **Unavailable is not empty (rule 1):** a missing root, a root that is no longer a directory, an unmounted volume
  (the root's `FileStore` changed since the pair was added, or the mount point is now empty while the base is
  not), or a permission error at the root returns `Snapshot.Unavailable`, so the pair pauses.
- **Lazy MD5:** streamed with a 64 KiB buffer, only for files whose size or mtime differs from the base (rule
  "quick check, lazy hashing").
- **Downloads (rule 6):** stream into `.<name>.drivesync-part` in the target folder, `FileChannel.force(true)`,
  verify size and MD5, re-check the target, then `Files.move(temp, target, ATOMIC_MOVE)`. When the target must
  be kept, it is moved to the recycle folder first. The same temp suffix as the phone, so each client ignores the
  other's leftovers.
- **Set the local mtime** after a download to Drive's `modifiedTime`, purely for the user's benefit (the phone
  cannot do this). The base records the mtime actually stored, and sides are still never compared by time
  (rule 3).
- **Uploads (rule 5):** read through a stream; `verifyBeforeCommit` re-stats the file (size + mtime) before the
  last chunk is sent.
- **Recycle (rule 10):** `.drivesync-recycle/<original path>` at the pair root, " (2)" on clashes, exactly like
  the phone. Never a permanent delete. Using the OS trash instead is open question 4.
- **Folder creation, moves:** `Files.createDirectories`, `Files.move` (atomic where the file system allows).
- **Windows-specific:** a file locked by another program fails that one action and is retried next run (FR-S9).

It must pass the shared `LocalStore` contract suite from D1, plus desktop-only tests (symlinks, unmounted
volume, permissions, case-insensitive file systems on Windows/macOS CI).

### 4.2 Change detection

| Layer | What | Notes |
| --- | --- | --- |
| File watcher | `io.methvin:directory-watcher` | Recursive. Uses inotify through the JDK `WatchService` on Linux, FSEvents through JNA on macOS (the JDK's macOS watcher only polls), and `ReadDirectoryChangesW` through the JDK on Windows |
| Debounce + stability | Per pair | After the first event, wait until the pair has been quiet for 3 s, then re-stat the changed paths; if any size or mtime is still moving, wait again (maximum 2 min). Then start a sync of that pair |
| Overflow | Watcher reports an overflow or fails to register a folder | Schedule a full scan of that pair; never treat it as a delete |
| Periodic full scan | Every pair | Default every 15 min (setting: 5 min–24 h). The safety net, as on the phone |
| Remote poll | Drive | Every 5 min while idle (setting). Uses the Drive Changes API once the shared `core-drive` has it; until then a full listing, which is correct but slower |
| Other triggers | Resume from sleep, network back, app start, "Sync now", pair settings changed | Section 5 |

- **inotify watch limit:** one watch per directory. The owner's machine allows 44,166
  (`fs.inotify.max_user_watches`). If registration fails, the pair falls back to periodic scans and the folder
  screen explains how to raise the limit.
- **Editors' save patterns** (write to temp, rename over the original) arrive as delete + create within
  milliseconds. The debounce merges them, and the scan simply sees the file modified.
- The engine's own downloads also produce events. That is harmless: echo suppression (rule 2) makes the next
  scan see "unchanged". To avoid useless runs, events for paths the engine wrote in the last few seconds with a
  matching size and mtime are dropped.

### 4.3 Ignore rules (shared with the phone)
The ignore list lives in `core-sync` (`IgnoreRules`), so both clients agree. D1 adds desktop patterns that are
harmless on the phone:
- `.DS_Store`, `Thumbs.db`, `desktop.ini`, `.directory` (KDE), `Icon\r`;
- `.~lock.*#` (LibreOffice), `~$*` (already there), `*.swp`, `*.swx`, `.*.kate-swp`, `4913` (vim's probe file),
  `.goutputstream-*` (GTK atomic saves), `*.crdownload`/`*.part` (already there).

User-defined include/exclude globs (PRD FR-P5) are a "should" item for both clients and wait for the phone to
define them, so the rules match.

### 4.4 Names that don't travel
Linux accepts almost any name; Android's storage and Windows do not (`:`, `?`, `"`, `*`, `<`, `>`, `|`, `\`,
trailing dots and spaces, reserved names like `CON`/`NUL` on Windows, case-only differences on macOS/Windows).
- D1 moves the phone's "names this side cannot hold" rule into `core-sync` as a shared, per-platform
  `NameRules`, so every client rejects the same names before writing (per-file failure, FR-S9, never a write
  under another name).
- The stored name-mapping layer from PRD 6.2 (rename such files instead of failing) is still open on the phone.
  The desktop gets it at the same time, from the same shared code.

---

## 5. Background behaviour

### 5.1 Sync service (in-process scheduler)
There is no WorkManager on the desktop. `core-service` holds a coroutine-based scheduler that ports the phone's
`PairSyncRunner` and `SyncCoordinator` logic:
- One `SyncEngine` per pair and **one run per pair at a time** (the engine's mutex, plus single-flight
  scheduling: a trigger during a run marks the pair "run again after this one").
- **At most 2 pairs syncing at once** (setting), fair round-robin across pairs.
- Error mapping identical to the phone: revoked sign-in or full Drive → pair needs attention + notification;
  network or server errors → quiet retry with exponential backoff and jitter (1 min doubling to 30 min); per-file
  failures → ERROR status and a "will be retried" notification.
- **Paused globally** (tray "Pause syncing for 1 hour / until I resume") and per pair.
- The mass-delete confirmation, "Sync now" and per-file conflict answers behave exactly as on the phone.

### 5.2 Tray
- Tray icon with a status badge (idle, syncing, paused, attention) and a menu: status line, **Sync now**,
  **Pause/Resume**, **Open Drive Sync**, **Open the Drive folder in the browser**, **Quit**.
- **Linux:** the StatusNotifierItem protocol over D-Bus (what Cinnamon, KDE, XFCE and GNOME with the AppIndicator
  extension display). Library candidate: `dorkbox/SystemTray`, which speaks AppIndicator/SNI; or a small
  dbus-java SNI implementation. The AWT `SystemTray` uses the old XEmbed protocol and is not used on Linux.
  **Spike S3** confirms the choice on Cinnamon.
- **No tray host** (plain GNOME): the app keeps working without the icon; closing the window minimises it, and
  the folder screen explains the AppIndicator extension.
- **Windows, macOS:** AWT `SystemTray` works well there (notification area, menu bar extra).

### 5.3 Window lifecycle
- Closing the window **keeps syncing in the background** (setting, on by default); a first-time hint says so.
  The Compose window is removed from composition when hidden, so its Skia resources are freed (section 5.8).
- **Quit** from the tray stops cleanly: cancel running transfers (each action is checkpointed, so nothing is
  lost), close the database, release the instance lock.

### 5.4 Start on login
| OS | Mechanism |
| --- | --- |
| Linux | `~/.config/autostart/<app-id>.desktop` with `Exec=… --background` (XDG Autostart spec). Under Flatpak, the Background portal (`RequestBackground` with `autostart=true`) instead |
| Windows | `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` value pointing at the installed exe with `--background` |
| macOS | A LaunchAgent plist in `~/Library/LaunchAgents` (v1 of macOS support); `SMAppService` later if a native helper is ever added |

Offered during onboarding (default on), toggled in Settings. `--background` starts with the tray only, no window.

### 5.5 Single instance
- An exclusive `FileChannel.tryLock()` on `$XDG_RUNTIME_DIR/<app-id>/instance.lock` (per-OS equivalent
  elsewhere).
- A Unix domain socket next to it (supported by the JDK on Linux, macOS and Windows 10+). A second launch
  connects, sends "show window" (or a command such as `--sync-now`), and exits.
- A stale lock (crash) is released by the OS when the process dies, so no manual cleanup is needed.

### 5.6 Network, metered connections, sleep and resume
- **Network:** on Linux, NetworkManager's D-Bus `StateChanged` and `Metered` properties (or the desktop portal's
  NetworkMonitor). A "network back" event starts a catch-up run. Elsewhere: a reachability check before each run,
  and backoff after failures.
- **Metered:** Linux v1 reads NetworkManager's `Metered` (yes / guess-yes) and pauses background syncs when the
  "Pause on metered connections" setting is on. "Sync now" ignores it, as on the phone. Windows
  (`ConnectionCost`) and macOS (`NWPath.isExpensive`) need native calls; the setting is hidden there until
  implemented.
- **Sleep/resume:** on Linux, logind's `PrepareForSleep` D-Bus signal. Before sleep, take a short "delay"
  inhibitor lock, cancel transfers cleanly (they resume next run), release it. After resume, rebuild the HTTP
  client's connections and start a catch-up run. A portable fallback for every OS: a 30-second ticker that
  notices the wall clock jumping ahead of the monotonic clock and treats it as a resume.
- **On battery:** an optional "Pause when on battery below 20 %" (UPower over D-Bus) is a later nice-to-have.

### 5.7 Notifications
- Linux: `org.freedesktop.Notifications` over D-Bus, with actions ("Review", "Confirm deletes") where the server
  supports them. Windows: tray balloon/toast through AWT; macOS: AWT notifications.
- Same rule as the phone: **notify only on a change** (a pair that stays paused doesn't notify every run). The
  categories match the phone's channels: needs attention, conflicts, errors (quiet), and an optional summary.
- An in-app "Do not disturb" (setting) and respect for the desktop's own do-not-disturb mode.

### 5.8 Memory and startup
- JVM flags in the launcher: `-XX:+UseSerialGC -Xmx256m -XX:MaxMetaspaceSize=128m`, `-XX:TieredStopAtLevel=1`
  for faster start, plus an AppCDS archive generated at build time.
- When the window is hidden, it is disposed and only the sync service, tray and watchers stay alive.
- **Spike S4** in D0 measures a hello-world Compose window + tray on the owner's 5.7 GB machine, idle and after
  closing the window. Target: under 150 MB RSS idle in the background. If it is far off, the fallback is a
  split into a headless service process and a UI process started on demand (more complexity; only if needed).

---

## 6. Storage and logging

### 6.1 Where things live

| What | Linux (XDG) | Windows | macOS |
| --- | --- | --- | --- |
| Database | `$XDG_DATA_HOME/drive-sync/drivesync.db` (default `~/.local/share`) | `%LOCALAPPDATA%\Drive Sync\` | `~/Library/Application Support/Drive Sync/` |
| Settings | `$XDG_CONFIG_HOME/drive-sync/settings.preferences_pb` (default `~/.config`) | `%APPDATA%\Drive Sync\` | `~/Library/Application Support/Drive Sync/` |
| Logs | `$XDG_STATE_HOME/drive-sync/logs/` (default `~/.local/state`) | `%LOCALAPPDATA%\Drive Sync\logs\` | `~/Library/Logs/Drive Sync/` |
| Cache | `$XDG_CACHE_HOME/drive-sync/` | `%LOCALAPPDATA%\Drive Sync\cache\` | `~/Library/Caches/Drive Sync/` |
| Lock, socket | `$XDG_RUNTIME_DIR/drive-sync/` | `%LOCALAPPDATA%\Drive Sync\run\` | `~/Library/Application Support/Drive Sync/run/` |
| Refresh token | Keyring (section 3.3) | Credential Manager | Keychain |

A small `AppDirs` class resolves these (no library); `DRIVESYNC_HOME` overrides everything for tests and
portable use. Files are created with owner-only permissions on Linux and macOS.

### 6.2 Database: Room (multiplatform, JVM) with bundled SQLite
- **Why Room and not SQLDelight or Exposed:** the phone's `core-data` schema (pairs, base entries, activity,
  conflicts, skipped) is Room. Using Room's JVM target with the same entities keeps the schema identical, so a
  later step can move entities and DAOs into `shared/` and share them. SQLDelight would be a fine choice on its
  own, but would fork the schema.
- `BaseStore.commit` applies each action's updates in **one transaction** (rule 2), exactly like the phone.
- WAL mode; schema exported to `core-data/schemas`; migrations tested.
- Desktop additions: the pair's local path, the root's `FileStore` identity (for the unmounted-volume check),
  watcher status.
- No Robolectric: Room tests run on the plain JVM with an in-memory database.

### 6.3 Settings: DataStore (preferences-core)
Same keys and defaults as the phone where they mean the same thing (sync interval, device name, log retention,
theme, accent), plus desktop keys: start on login, keep running when closed, pause on metered, remote poll
interval, update check.

Device name for conflict copies defaults to the computer's host name, editable in Settings.

### 6.4 Logging
- SLF4J + Logback: a rolling file (5 × 10 MB) in the logs folder, and the console in development.
- **Never** file contents, tokens or `Authorization` headers. OkHttp logging is at most `BASIC`, and only in debug.
- Paths are logged; **"Export logs"** (Settings) zips logs plus the activity log, with an option to redact paths,
  for bug reports (FR-M2).
- The activity log (database) is the user-facing history; the log files are for debugging.

---

## 7. UI

Same screens and words as the phone, laid out for a window. Built with Compose Multiplatform + Material 3,
reusing the phone's design tokens (shapes, type roles, connected settings groups, toggle-button groups) and its
fonts and icons: Google Sans Flex (OFL) and Material Symbols Rounded (Apache 2.0), with their notices.

### 7.1 Shell
- **Sidebar** (navigation rail when narrow): Folders, Conflicts (badge), Activity, Settings; account and global
  status at the bottom.
- **Folders is list-detail:** the folder list on the left, the selected folder's detail on the right. Under
  ~800 dp it collapses to one pane.
- Default window 1000 × 680, minimum 720 × 480; size and position remembered.
- Native window decorations on Linux (client-side decorations differ by desktop and break window-manager
  behaviour). A title bar that blends into the content can come later on Windows/macOS.
- **Keyboard:** `Ctrl+N` add folder, `Ctrl+R`/`F5` sync now, `Ctrl+,` settings, `Ctrl+1…4` sections, `Ctrl+Q` quit;
  shown in tooltips and menus. Full keyboard navigation and screen-reader labels (Compose's accessibility on the
  JVM uses the Java Access Bridge on Windows and AT-SPI via the Java ATK wrapper on Linux; verify in D8).
- **Theme:** system/light/dark, accent picker (8 accents, same tonal-spot schemes as the phone through
  material-color-utilities), pure-black option. On Linux, follow the portal's `color-scheme` and, where the
  desktop provides it, its `accent-color`: the desktop equivalent of Material You.

### 7.2 Screens

| Screen | Phone equivalent | Desktop adaptation |
| --- | --- | --- |
| **Onboarding / sign-in** | Onboarding | Welcome → "Sign in with Google" opens the browser (loopback flow) with a "Waiting for the browser…" state and cancel → finds or creates the Drive Sync root → options: start on login, keep running when closed, notifications. Explains plainly that only files made by Drive Sync (on any device) are visible |
| **Folders (list)** | Home | Folder rows with status chip, last sync, progress ("3 / 182 files"), local and Drive paths. Toolbar: Add folder, Sync all. Drop a folder onto the window to add it |
| **Add folder** | Add-folder wizard | A dialog: pick a folder (XDG portal FileChooser on Linux, native dialogs elsewhere) **or** pick an existing Drive Sync folder to link (default when the names match, like the phone) → name → direction and options → review (file counts on both sides; first sync only copies and links). Blocks overlapping folders (FR-P7), the home folder itself, and system folders |
| **Folder detail** | Pair detail | Status and fixes (try again, choose the folder again, recreate the Drive folder, confirm deletes, restore instead of deleting), recent activity, settings, pause, remove. Buttons: **Show in file manager**, **Open in Google Drive** |
| **Files** | Files screen | Tree/table of the folder's files with their sync state; sortable; right-click: show in file manager, open in Drive |
| **Conflicts** | Conflicts | Table of conflicts with per-file answers (keep this computer's, keep Drive's, keep both) |
| **Activity** | Activity | Filterable timeline, search, export |
| **Settings** | Settings | Account and sign-out, sync interval and remote poll, metered/battery rules, start on login, keep running when closed, notifications, device name, theme and accent, log retention, export logs, update check, about and licenses |
| **Tray menu** | Notification / tile | Section 5.2 |

Every screen has empty, loading and error states. Screens follow the phone's split: a stateless composable,
a thin ViewModel and a route.

---

## 8. Packaging, updates and CI

### 8.1 Linux (v1)

| Format | Built with | Notes |
| --- | --- | --- |
| **AppImage** (first) | Compose `createReleaseDistributable` (app image with jlink runtime) → pinned `appimagetool` + type2 runtime, verified by SHA-256 | Runs on most distributions; embeds update information (8.4) |
| **deb** (first) | Compose `packageReleaseDeb` (jpackage) | For Mint/Ubuntu/Debian; installs to `/opt/drive-sync` with a launcher in `/usr/bin` |
| rpm | Compose `packageReleaseRpm` | Fedora/openSUSE; needs `rpmbuild` on the CI runner |
| Flatpak | Flathub manifest over the distributable | Later: sandboxed file access needs `--filesystem` grants or the Documents portal, and tray/autostart go through portals. Worth doing once v1 is stable |

Shared Linux files in `packaging/linux/`: `<app-id>.desktop`, `<app-id>.metainfo.xml` (AppStream), hicolor PNG
and SVG icons, and `package-linux.sh` for the AppImage step.

### 8.2 Windows (later)
- **MSI** through Compose/jpackage (WiX), per-user install, Start-menu entry, upgrade GUID fixed so updates
  replace the old version. Also a **portable zip**.
- **Signing:** SignPath Foundation's free code-signing for open-source projects (Authenticode), applied to the
  exe and the MSI in the release workflow. Unsigned builds trigger SmartScreen warnings.
- OS integration to add: Run-key autostart, toast notifications, `ConnectionCost` for metered, power events,
  Credential Manager (already covered by `java-keyring`), reserved names and case-insensitive paths (shared
  `NameRules`).

### 8.3 macOS (later)
- **DMG** through Compose/jpackage; Apple Silicon first (x86_64 if there is demand).
- **Signing + notarization:** an Apple Developer ID (paid membership), hardened runtime with the JVM
  entitlements (`allow-jit`, `allow-unsigned-executable-memory`, `disable-library-validation`), then
  `notarytool` and `stapler`. The Compose Gradle plugin supports both. Without it, users must approve the app in
  System Settings on first launch.
- OS integration to add: LaunchAgent autostart, Keychain, FSEvents (watcher library already handles it), menu-bar
  tray, `NWPath` for metered, and Unicode normalisation of file names (macOS stores NFD; Drive and Linux usually
  NFC; `NameRules` must compare normalised names).

### 8.4 Updates
- **Update check:** once a day, `GET https://api.github.com/repos/<owner>/<repo>/releases/latest`, compare
  versions, show "Update available" in Settings and the tray. It is the only network call that does not go to
  Google, so it is **disclosed during onboarding and can be turned off** (open question 5).
- **AppImage:** "Update now" downloads the new AppImage, checks its SHA-256 against `SHA256SUMS`, checks the
  **Ed25519 signature** of `SHA256SUMS` with a public key built into the app (the JDK verifies Ed25519 with no
  library), replaces `$APPIMAGE` atomically and restarts. The AppImage also embeds zsync update information so
  AppImageUpdate-style tools work.
- **deb/rpm:** notify only, with a link; an apt repository can come later.
- **Windows:** download the MSI, verify as above, run `msiexec` and exit. **macOS:** notify only at first.
- The release signing key lives only in GitHub Actions secrets.

### 8.5 GitHub Actions
- **`ci.yml`** on pushes to `main` and on pull requests: checkout with submodules, Temurin JDK 21, Gradle setup,
  `./gradlew check` (Detekt, ktlint, unit tests, Kover ≥ 70 % on core modules). Linux only at first; a
  Windows and macOS job for `core-local` tests is added with those platforms (file-system semantics differ).
- **`release.yml`** on tags `v*`: build per OS (jpackage cannot cross-build), Linux → AppImage + deb (+ rpm),
  generate `SHA256SUMS`, sign it, create a **draft** GitHub Release for review. Secrets: the Desktop client id and
  secret, the update-signing key; later SignPath and Apple credentials.
- All third-party actions **pinned to a commit SHA**; Renovate or Dependabot keeps them and Gradle dependencies
  current; the submodule bump is a normal pull request.
- Optional: a changelog generated from commit messages at release time.

---

## 9. What Windows and macOS need (summary)

| Area | Windows | macOS |
| --- | --- | --- |
| Packaging | MSI + portable zip | DMG |
| Signing | SignPath Foundation (free for OSS) | Developer ID + notarization (paid) |
| Tray | AWT `SystemTray` | AWT `SystemTray` (menu bar) |
| Autostart | `HKCU\…\Run` | LaunchAgent |
| Token store | Credential Manager | Keychain |
| File watching | `ReadDirectoryChangesW` (JDK) | FSEvents (JNA via the watcher library) |
| Metered | `ConnectionCost` (WinRT via JNA) | `NWPath.isExpensive` (native) |
| Sleep/resume | `WM_POWERBROADCAST` or the clock-jump fallback | `NSWorkspace` notifications or the fallback |
| File names | Reserved names, forbidden characters, case-insensitive | NFD normalisation, case-insensitive by default |
| Locked files | Common (Office): per-file retry | Rare |
| Folder picker | Native dialog | Native dialog |
| CI | `windows-latest` runner | `macos-15` runner |

None of this touches the sync engine.

---

## 10. Repository layout

```
driveSync-desktop/
├── app/                  Entry point: main(), AppGraph (manual DI), window, navigation, tray wiring, CLI flags
├── build-logic/          Gradle convention plugins (jvm library, compose, detekt/ktlint, kover)
├── core-auth/            Desktop OAuth: loopback + PKCE, token refresh, keyring storage, AuthProvider
├── core-data/            Room (JVM) database, BaseStore, pair/activity/conflict repositories, DataStore settings, AppDirs, logging setup
├── core-local/           NioLocalStore, file watcher, debounce and stability check, unmounted-volume detection
├── core-platform/        OS integration behind interfaces: tray, autostart, single instance, notifications,
│                         network/metered, sleep/resume, folder picker, reveal in file manager, theme/accent;
│                         one package per OS (linux/, windows/, macos/)
├── core-service/         The sync service: scheduler, triggers, per-pair runner, error mapping, update checker
├── core-ui/              Theme, design tokens, shared components, fonts and icons
├── feature-folders/      Folder list, add folder, folder detail, Files screen
├── feature-conflicts/    Conflicts screen
├── feature-activity/     Activity log
├── feature-settings/     Onboarding and settings
├── packaging/
│   ├── linux/            .desktop entry, AppStream metainfo, icons, AppImage script
│   ├── windows/          MSI/installer resources, signing config
│   └── macos/            Entitlements, DMG resources
├── scripts/              Developer and release helper scripts
├── external/             The Android repository as a git submodule (added in D2): provides the shared engine
├── docs/
│   ├── PLAN.md           This plan
│   └── spikes/           Spike results (D0)
├── gradle/               Wrapper and version catalog (D2)
├── .github/workflows/    ci.yml, release.yml (D2, D9)
└── README.md
```

Package root: `io.github.drivesync.desktop` (a placeholder, like the phone's; open question 7).

Module dependencies (arrows point at what a module uses):

```
app ──► feature-* ──► core-ui
 │          └──────► core-service ──► core-data ──► core-sync (shared)
 │                        ├─────────► core-local ─► core-sync
 │                        ├─────────► core-auth ──► core-drive (shared) ──► core-sync
 │                        └─────────► core-platform
 └──► everything (wiring only)
```

`core-sync`, `core-drive`, `core-data`, `core-local`, `core-auth` and `core-service` have no Compose dependency
and are testable on the plain JVM.

---

## 11. Test strategy
- **The engine** (`core-sync`) keeps its exhaustive tests in the Android repo; this repo's CI also runs them
  through the composite build on every submodule bump.
- **`core-local`:** the shared `LocalStore` contract suite against `NioLocalStore` on real temporary folders;
  desktop-specific cases (symlinks, unreadable files, unmounted volume, locked files on Windows, case-insensitive
  and NFD file systems on Windows/macOS runners); engine scenarios with `NioLocalStore` + `FakeRemoteStore`,
  including crash injection mid-download (temp file left behind → cleaned next run, nothing half-written visible).
- **Watcher:** real file-system tests with generous timeouts: create/modify/rename/delete, editor-style atomic
  saves, overflow → full scan, the engine's own writes don't cause runs.
- **`core-auth`:** the loopback flow against MockWebServer (state mismatch, timeout, cancel, `invalid_grant`,
  revoke), PKCE vectors, token refresh timing, keyring behind an interface with an in-memory fake.
- **`core-drive` over HTTP:** reuse the shared `FakeDriveServer`.
- **`core-data`:** Room on the JVM with an in-memory database; migration tests; the single-transaction commit.
- **`core-service`:** scheduler tests with virtual time (Turbine, `runTest`): debounce, single-flight per pair,
  concurrency limit, backoff, pause/resume, metered rule, resume-from-sleep catch-up.
- **UI:** Compose desktop UI tests for the stateless screens, plus screenshot tests rendered off-screen, like the
  phone's.
- **Manual multi-device checklist** (`docs/desktop-testing.md`, written in D10), modelled on the phone's device
  testing: phone and desktop on one folder; edits both ways; simultaneous edit → keep-both; renames and moves
  both ways; Drive trash → local recycle; unplugged USB drive → pause, no deletes; sleep mid-transfer; network
  drop; sign-out; 50,000-file folder; 5 GB file.
- **Coverage:** Kover ≥ 70 % on `core-*` modules except `core-platform`'s OS adapters (verified manually),
  as on the phone.

---

## 12. Build order

Each milestone is one small, reviewable change: build, run tests, summarise, stop for review.

| # | Milestone | Done when |
| --- | --- | --- |
| **D0** | **Spikes** (throwaway code in `scratch/`, git-ignored; results in `docs/spikes/`): **S1** `drive.file` visibility across clients in one Cloud project (gate, section 3.4); **S2** loopback + PKCE sign-in and Secret Service storage on Mint; **S3** tray on Cinnamon (SNI library choice); **S4** idle memory of a Compose window + tray; **S5** watcher behaviour with real editors and the inotify limit | Each spike has a written result; S1 passed or the plan is re-scoped |
| **D1** | **Shared core** (in the Android repo, its own review): `shared/` included build with `core-sync` and JVM `core-drive`; Android build unchanged; test fixtures and the `LocalStore` contract suite; desktop ignore patterns and shared `NameRules` | Android CI green; the phone app behaves the same |
| **D2** | **Desktop skeleton:** Gradle wrapper, version catalog, `build-logic`, submodule + `includeBuild`, Detekt/ktlint/Kover, `ci.yml`, an empty window | `./gradlew check` green locally and in CI |
| **D3** | **`core-local`:** `NioLocalStore` passing the contract suite; engine scenario tests on real folders | Tests green, coverage ≥ 70 % |
| **D4** | **`core-auth`** and a **headless `sync-once` debug command** that signs in and syncs one folder against real Drive | One real folder syncs both ways with the phone, from the command line |
| **D5** | **`core-data`:** Room schema, `BaseStore`, repositories, settings, `AppDirs`, logging | Tests green |
| **D6** | **`core-service`:** scheduler, watcher triggers, periodic scans, remote polling, backoff, error mapping, notifications interface | Virtual-time tests green; the headless app keeps a folder in sync |
| **D7** | **`core-platform` (Linux):** single instance, tray, autostart, notifications, NetworkManager/metered, logind sleep, portal folder picker, reveal in file manager | Each works on Mint (manual checklist) |
| **D8** | **UI**, in three reviewable parts: (a) theme, components, shell, onboarding; (b) folders list/detail/add/Files; (c) conflicts, activity, settings | Screenshots of every screen; UI tests green |
| **D9** | **Linux packaging and release:** deb + AppImage, desktop entry, metainfo, icons, `release.yml`, signed checksums, update check | A draft GitHub Release installs and runs on a clean Mint VM |
| **D10** | **Real-world testing round** with the phone (`docs/desktop-testing.md`), fixes | Checklist done, no data-loss bugs |
| D11 | Windows support (section 9) | MSI installs; tests green on a Windows runner |
| D12 | macOS support (section 9) | Notarized DMG (if a Developer ID is available) |

---

## 13. Risks

| # | Risk | Mitigation |
| --- | --- | --- |
| R1 | A Desktop OAuth client can't see the phone's files under `drive.file` | Spike S1 before any product code; fallback is Full Drive mode with the user's own client |
| R2 | JVM idle memory on a 5.7 GB machine | Spike S4; tuned flags; window disposed when hidden; split processes only if needed |
| R3 | Linux tray fragmentation (no tray on plain GNOME, XEmbed vs SNI) | SNI over D-Bus; the app works without a tray; spike S3 |
| R4 | No Secret Service on some desktops | Clear message; open question 8 for an encrypted fallback |
| R5 | Engine drift between phone and desktop (different conflict names, temp suffixes, rules) | One `core-sync` via the submodule; both CIs run the same engine tests |
| R6 | Names valid on Linux but not on Android/Windows | Shared `NameRules`; per-file failure, never a silent rename; name-mapping layer later for both |
| R7 | inotify watch limit on huge trees | Fallback to periodic scans with an explanation |
| R8 | An unmounted USB/network drive looks empty | Rule 1 check on the root's `FileStore` identity and empty-root detection → pause |
| R9 | Consent screen left in "Testing" → refresh tokens expire after 7 days | Publish the consent screen to production before the first release (non-sensitive scope) |
| R10 | Drive API quota is shared per Cloud project by all phone and desktop users | Backoff, partial fields, the Changes API, a 5-minute minimum remote poll |
| R11 | Long desktop transfers (multi-GB) restart from zero after a kill | Persist resumable upload sessions in the shared `core-drive` (already a known gap on the phone) |
| R12 | Update channel abused to ship a malicious build | Ed25519-signed checksums verified by the app; signing key only in CI secrets; draft releases reviewed |

---

## 14. Open questions for the owner

1. **Stack and sharing:** approve Compose Multiplatform Desktop, and the submodule + `shared/` included build,
   which needs the D1 restructuring change in the Android repo?
2. **Cloud project:** may the Desktop OAuth client be created in the same Google Cloud project as the Android
   clients (required for S1)? Is the consent screen already "In production"?
3. **Full Drive access:** keep desktop v1 on `drive.file` only and follow the Android Full Drive design when it
   lands, or wait for it and ship both modes together?
4. **Local deletes:** keep the per-folder `.drivesync-recycle` folder (same as the phone), or use the desktop's
   trash (`~/.local/share/Trash`) on the computer?
5. **Update check:** on by default (disclosed in onboarding), or off by default to keep "no servers but Google"?
6. **Linux formats:** AppImage + deb first, rpm and Flatpak later: is that the right order?
7. **App identity:** the reverse-DNS app id (for the `.desktop` file, AppStream and a future Flathub listing) and
   the package root. A Flathub id must match a domain or code-hosting account the owner controls.
8. **No keyring:** refuse to remember the sign-in (v1 plan), or offer a passphrase-encrypted token file?
9. **Windows and macOS:** which comes first after Linux, and is a paid Apple Developer ID wanted for notarization?
10. **License:** the Android repository has no license file yet. The desktop should use the same one; which?
