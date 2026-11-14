# Drive Sync for desktop

Two-way sync between folders on your computer and Google Drive, working together with the
[Drive Sync Android app](https://github.com/shonnoronha/driveSync) on the same Drive folders.

> **Status: planning.** Nothing is built yet. The full plan is in [`docs/PLAN.md`](docs/PLAN.md).

## What it will do
- Keep chosen folders on your computer in two-way sync with folders inside **Drive Sync** in your Google Drive,
  the same folders your phone syncs. Change a file on either device, and the other follows.
- Run quietly in the background: a tray icon, start on login, file changes picked up within seconds.
- Never lose data, with the same safety rules as the phone app, checked against the phone's own test scenarios:
  a missing folder pauses instead of deleting, conflicts keep both versions, deletes go to Drive's trash or a local
  recycle folder, and a large deletion asks first.
- Talk only to your Google Drive. No account of ours, no server in the middle, no analytics.

## Built with
Rust: a pure sync-engine crate, Tauri 2 for the desktop shell (tray, autostart, installers, signed updates) and
Leptos for the interface.

## Platforms
Linux first (AppImage and deb). Windows and macOS are planned.

## Repository layout
| Folder | Contents |
| --- | --- |
| `crates/drivesync-core/` | The sync engine |
| `crates/drivesync-drive/`, `crates/drivesync-auth/` | Google Drive client and sign-in |
| `crates/drivesync-local/` | Local folder access and file watching |
| `crates/drivesync-db/` | Database, settings, app folders |
| `crates/drivesync-service/` | The background sync service |
| `crates/drivesync-platform/` | OS integration (network, sleep, theme) |
| `crates/drivesync-ipc/` | Types shared by the app and its interface |
| `app/src-tauri/`, `app/ui/` | The desktop app and its interface |
| `packaging/` | Linux, Windows and macOS packaging files |
| `external/` | The Android repository as a submodule, for the shared test scenarios |
| `docs/` | The plan and spike results |

## Building
Not possible yet. Building will need a current stable Rust toolchain and, on Linux, the WebKitGTK 4.1,
AppIndicator and libsecret development packages. OAuth client ids are never committed: they go in a git-ignored
`local.properties`.
