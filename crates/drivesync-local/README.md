# drivesync-local

The computer side of a folder: `FsLocalStore` (lazy MD5, temp file → verify → atomic rename, recycle folder,
unavailable-is-not-empty, unmounted-volume detection), the recursive file watcher and the debounce and stability
check.

Not built yet. See `docs/PLAN.md`, section 4 (milestone D5).
