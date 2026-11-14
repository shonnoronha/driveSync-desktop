# Drive Sync for desktop

Two-way sync between folders on your computer and Google Drive, working together with the
[Drive Sync Android app](https://github.com/shonnoronha/driveSync) on the same Drive folders.

> **Status: planning.** Nothing is built yet. The full plan is in [`docs/PLAN.md`](docs/PLAN.md).

## What it will do
- Keep chosen folders on your computer in two-way sync with folders inside **Drive Sync** in your Google Drive,
  the same folders your phone syncs. Change a file on either device, and the other follows.
- Run quietly in the background: a tray icon, start on login, file changes picked up within seconds.
- Never lose data, with the same sync engine and the same safety rules as the phone app: a missing folder pauses
  instead of deleting, conflicts keep both versions, deletes go to Drive's trash or a local recycle folder, and a
  large deletion asks first.
- Talk only to your Google Drive. No account of ours, no server in the middle, no analytics.

## Platforms
Linux first (AppImage and deb). Windows and macOS are planned.

## Repository layout
| Folder | Contents |
| --- | --- |
| `app/` | Entry point, window, navigation, wiring |
| `core-auth/` | Google sign-in (loopback + PKCE) and keyring storage |
| `core-data/` | Database, settings, app folders, logging |
| `core-local/` | Local folder access and file watching |
| `core-platform/` | Tray, autostart, notifications and other OS integration |
| `core-service/` | The background sync service |
| `core-ui/`, `feature-*/` | Theme, components and screens |
| `packaging/` | Linux, Windows and macOS packaging files |
| `external/` | The Android repository as a submodule, for the shared sync engine |
| `docs/` | The plan and spike results |

## Building
Not possible yet. Building will need JDK 21. OAuth client ids are never committed: they go in a git-ignored
`local.properties`.
