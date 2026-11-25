//! Change detection: a recursive file watcher per pair (inotify on Linux, FSEvents on macOS,
//! `ReadDirectoryChangesW` on Windows), debounced. The engine always scans the whole pair, so the watcher only
//! has to say "something changed here"; the periodic full scan in the service catches anything it misses.

use std::path::{Path, PathBuf};
use std::time::Duration;

use drivesync_core::plan::{RECYCLE_FOLDER, TEMP_SUFFIX};
use notify::RecursiveMode;
use notify_debouncer_mini::{DebounceEventResult, Debouncer, new_debouncer};

use crate::store::is_desktop_junk;

/// Why a watcher could not (fully) watch a folder.
#[derive(Debug, Clone)]
pub struct WatchError(pub String);

/// Keeps one folder watched while alive. Dropping it stops the watcher.
pub struct PairWatcher {
    _debouncer: Debouncer<notify::RecommendedWatcher>,
    root: PathBuf,
}

/// True for paths whose changes never need a sync: the engine's own temp files and recycle folder, desktop junk.
pub fn is_noise(root: &Path, path: &Path) -> bool {
    let Ok(rel) = path.strip_prefix(root) else {
        return true;
    };
    // The root itself changes whenever an entry inside it does; that entry has its own event.
    if rel.as_os_str().is_empty() {
        return true;
    }
    let mut parts = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned());
    let first = parts.next();
    if first.as_deref() == Some(RECYCLE_FOLDER) {
        return true;
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    name.ends_with(TEMP_SUFFIX) || is_desktop_junk(&name)
}

impl PairWatcher {
    /// Watches `root` recursively and calls `on_change` (from a watcher thread) after `quiet` with no events,
    /// with the absolute paths that changed (noise left out, never empty). `on_error` is called when events were
    /// lost (overflow) or a folder could not be watched: the caller should fall back to a full scan.
    pub fn start(
        root: &Path,
        quiet: Duration,
        on_change: impl Fn(Vec<PathBuf>) + Send + 'static,
        on_error: impl Fn(WatchError) + Send + 'static,
    ) -> Result<PairWatcher, WatchError> {
        let watched = root.to_path_buf();
        let handler = move |result: DebounceEventResult| match result {
            Ok(events) => {
                let mut paths: Vec<PathBuf> = events
                    .into_iter()
                    .map(|e| e.path)
                    .filter(|p| !is_noise(&watched, p))
                    .collect();
                paths.sort();
                paths.dedup();
                if !paths.is_empty() {
                    on_change(paths);
                }
            }
            Err(e) => on_error(WatchError(e.to_string())),
        };
        let mut debouncer = new_debouncer(quiet, handler).map_err(|e| WatchError(e.to_string()))?;
        debouncer
            .watcher()
            .watch(root, RecursiveMode::Recursive)
            .map_err(|e| WatchError(format!("can't watch {}: {e}", root.display())))?;
        Ok(PairWatcher {
            _debouncer: debouncer,
            root: root.to_path_buf(),
        })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }
}

/// The inotify watch limit on Linux, for the "raise the limit" hint.
pub fn inotify_watch_limit() -> Option<u64> {
    std::fs::read_to_string("/proc/sys/fs/inotify/max_user_watches")
        .ok()?
        .trim()
        .parse()
        .ok()
}
