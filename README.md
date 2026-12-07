# Drive Sync for desktop

Two-way sync between folders on your computer and Google Drive, working together with the
[Drive Sync Android app](https://github.com/shonnoronha/driveSync) on the same Drive folders.

> **Status: early development.** The sync engine, Google Drive client, sign-in, storage, background service,
> command-line tool, window UI and desktop shell are built and tested; the AppImage, deb and rpm packages build and
> update themselves from signed GitHub releases. Syncing against a real Google Drive account is being tried now.
> See [`docs/PLAN.md`](docs/PLAN.md).

## What it will do
- Keep chosen folders on your computer in two-way sync with folders inside **Drive Sync** in your Google Drive,
  the same folders your phone syncs. Change a file on either device, and the other follows.
- Run quietly in the background: a tray icon, start on login, file changes picked up within seconds.
- Never lose data, with the same safety rules as the phone app, checked by the phone engine's own tests, ported to Rust:
  a missing folder pauses instead of deleting, conflicts keep both versions, deletes go to Drive's trash or a local
  recycle folder, and a large deletion asks first.
- Talk only to your Google Drive. No account of ours, no server in the middle, no analytics.
- Coming next: **private folders**, end-to-end encrypted so Google stores only scrambled file contents
  ([format draft](docs/PRIVATE-FOLDERS.md)).

## Built with
Rust: a pure sync-engine crate, Tauri 2 for the desktop shell (tray, autostart, installers, signed updates) and
Leptos for the interface.

## Platforms
Linux first: AppImage, deb (Debian, Ubuntu, Mint) and rpm (Fedora, openSUSE). Windows and macOS are planned.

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
| `crates/drivesync-vault/` | Private folders: recovery phrase, keys and encryption (not used yet) |
| `crates/drivesync-cli/` | `drivesync`, the command-line client |
| `app/src-tauri/`, `app/ui/` | The desktop app and its interface |
| `packaging/` | Linux, Windows and macOS packaging files |
| `scripts/` | Build helpers: the memory-safe build lock, release assets and the update feed |
| `docs/` | The plan and the private-folder format |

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

Dependencies are checked with [`cargo deny`](https://github.com/EmbarkStudios/cargo-deny) (licences, security
advisories, crate sources; see `deny.toml`):

```bash
cargo deny --workspace check
```

## Releases and updates
Pushing a tag `vX.Y.Z` (matching `version` in `app/src-tauri/tauri.conf.json`) builds the AppImage, deb and rpm
and opens a **draft** GitHub release with them, their checksums and `latest.json`. Publishing the draft makes it
the latest release, and installed copies offer the update (Settings → About, or the tray menu).

Updates are signed: the app only installs a package signed with the project's updater key, whose public half is
in `tauri.conf.json`. The release workflow needs these repository secrets:

| Secret | What |
| --- | --- |
| `DRIVESYNC_DESKTOP_CLIENT_ID`, `DRIVESYNC_DESKTOP_CLIENT_SECRET` | The Google sign-in client |
| `TAURI_SIGNING_PRIVATE_KEY` | The updater signing key (the private key file's contents) |
| `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` | Its password (empty if none) |

Losing the signing key means installed copies can no longer be updated; keep a backup of it.
