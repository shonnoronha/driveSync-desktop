//! A quick look inside a folder before it is added: how many files and how much data, so a wrong pick (a whole
//! drive, a huge media folder) is noticed before the first sync.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use drivesync_core::plan::{RECYCLE_FOLDER, TEMP_SUFFIX};

use crate::store::is_desktop_junk;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct FolderSummary {
    pub files: u64,
    pub folders: u64,
    pub bytes: u64,
    /// False when counting stopped at the entry or time limit: the real numbers are larger.
    pub complete: bool,
}

/// Counts what a sync would see under `root`: regular files and folders, without symlinks, desktop junk, the
/// recycle folder and unfinished downloads. Stops after `max_entries` entries or `time_limit`. Subfolders that
/// can't be read are skipped; only an unreadable `root` is an error.
pub fn summarize(
    root: &Path,
    max_entries: u64,
    time_limit: Duration,
) -> std::io::Result<FolderSummary> {
    let started = Instant::now();
    let mut summary = FolderSummary {
        complete: true,
        ..FolderSummary::default()
    };
    let mut pending: Vec<PathBuf> = Vec::new();
    let mut dir = Some(root.to_path_buf());
    while let Some(current) = dir.take().or_else(|| pending.pop()) {
        let reader = match std::fs::read_dir(&current) {
            Ok(r) => r,
            Err(e) if current == root => return Err(e),
            Err(_) => continue,
        };
        for item in reader.flatten() {
            if summary.files + summary.folders >= max_entries || started.elapsed() > time_limit {
                summary.complete = false;
                return Ok(summary);
            }
            let name = item.file_name();
            let Some(name) = name.to_str() else { continue };
            if is_desktop_junk(name)
                || name.ends_with(TEMP_SUFFIX)
                || (current == root && name == RECYCLE_FOLDER)
            {
                continue;
            }
            let Ok(meta) = std::fs::symlink_metadata(item.path()) else {
                continue;
            };
            let kind = meta.file_type();
            if kind.is_dir() {
                summary.folders += 1;
                pending.push(item.path());
            } else if kind.is_file() {
                summary.files += 1;
                summary.bytes += meta.len();
            }
        }
    }
    Ok(summary)
}
