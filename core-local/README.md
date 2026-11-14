# core-local

The computer side of a folder: `NioLocalStore` (implements the shared `LocalStore` on `java.nio`: lazy MD5,
temp file → verify → atomic rename, recycle folder, unavailable-is-not-empty), the recursive file watcher, the
debounce and stability check, and unmounted-volume detection.

Not built yet. See `docs/PLAN.md`, section 4 (milestone D3).
