# Drive Sync for desktop

Two-way sync between folders on your computer and Google Drive, working together with the
[Drive Sync Android app](https://github.com/shonnoronha/driveSync) on the same Drive folders.

> **Status: early development.** The sync engine, Google Drive client, sign-in, storage, background service,
> command-line tool, window UI and desktop shell are built and tested, and the deb and rpm packages build; nothing
> has been tried against a real Google Drive account yet. See [`docs/PLAN.md`](docs/PLAN.md).

## What it will do
- Keep chosen folders on your computer in two-way sync with folders inside **Drive Sync** in your Google Drive,
  the same folders your phone syncs. Change a file on either device, and the other follows.
- Run quietly in the background: a tray icon, start on login, file changes picked up within seconds.
- Never lose data, with the same safety rules as the phone app, checked by the phone engine's own tests, ported to Rust:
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
| `crates/drivesync-cli/` | `drivesync`, the command-line client |
| `app/src-tauri/`, `app/ui/` | The desktop app and its interface |
| `packaging/` | Linux, Windows and macOS packaging files |
| `docs/` | The plan and spike results |

## Building
You need a current stable Rust toolchain (pinned in `rust-toolchain.toml`).

Google sign-in needs a **Desktop app** OAuth client from the same Google Cloud project as the Android app. Put it
in a git-ignored `local.properties` at the repository root (never commit it):

```
drivesync.desktopClientId=…apps.googleusercontent.com
drivesync.desktopClientSecret=…
```

The engine and the command-line client:

```bash
cargo test
cargo run -p drivesync-cli -- help
```

The desktop app also needs, on Debian/Ubuntu/Mint,
`libwebkit2gtk-4.1-dev libayatana-appindicator3-dev librsvg2-dev libssl-dev libsecret-1-dev libxdo-dev`, plus
[`trunk`](https://trunkrs.dev) and the Tauri CLI. Then, from `app/src-tauri`: `cargo tauri dev`, or
`cargo tauri build` for the AppImage, deb and rpm.

On a machine with little memory, run builds through `scripts/build-locked.sh` (one build at a time, only while
enough memory is free).
