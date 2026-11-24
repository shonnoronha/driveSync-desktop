//! Ignore rules, conflict-copy names and lazy-hashing requirements. Each must match the phone engine
//! byte for byte, because both clients write to the same Drive folders.

use std::collections::{HashMap, HashSet};

use super::types::ConflictStamp;
use crate::model::{BaseSnapshot, LocalEntry, RelPath, RemoteEntry};

/// Suffix of hidden in-progress download files: `.photo.jpg.drivesync-part`.
pub const TEMP_SUFFIX: &str = ".drivesync-part";

/// Local recycle folder at the pair root (rule 10).
pub const RECYCLE_FOLDER: &str = ".drivesync-recycle";

const IGNORED_SUFFIXES: [&str; 4] = [".tmp", ".crdownload", ".part", TEMP_SUFFIX];

/// Paths that scans and the planner never touch.
pub fn is_ignored(path: &RelPath) -> bool {
    path.first_segment() == RECYCLE_FOLDER || path.segments().any(is_ignored_name)
}

pub fn is_ignored_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    IGNORED_SUFFIXES.iter().any(|s| lower.ends_with(s))
        || name.starts_with("~$")
        || name == ".thumbnails"
        || name.starts_with(".trashed-")
}

/// Hidden temp path a download streams into before verify + rename.
pub fn temp_path_for(path: &RelPath) -> RelPath {
    path.sibling(&format!(".{}{TEMP_SUFFIX}", path.name()))
}

pub fn is_temp_name(name: &str) -> bool {
    name.ends_with(TEMP_SUFFIX)
}

/// Builds conflict-copy names such as `report (conflict 2026-11-12 14-30 Pixel).docx`, unique against every
/// path in `taken` and every name it handed out before.
pub struct ConflictNamer {
    used: HashSet<RelPath>,
    label: String,
}

impl ConflictNamer {
    pub fn new(stamp: &ConflictStamp, taken: HashSet<RelPath>) -> Self {
        let t = stamp.time;
        let label = format!(
            "conflict {:04}-{:02}-{:02} {:02}-{:02} {}",
            t.year,
            t.month,
            t.day,
            t.hour,
            t.minute,
            sanitize_device(&stamp.device_name)
        );
        ConflictNamer { used: taken, label }
    }

    pub fn conflict_path(&mut self, original: &RelPath) -> RelPath {
        let name = original.name();
        let (stem, ext) = match name.rfind('.') {
            Some(dot) if dot > 0 => (&name[..dot], &name[dot..]),
            _ => (name, ""),
        };
        let mut candidate = original.sibling(&format!("{stem} ({}){ext}", self.label));
        let mut n = 2;
        while self.used.contains(&candidate) {
            candidate = original.sibling(&format!("{stem} ({} {n}){ext}", self.label));
            n += 1;
        }
        self.used.insert(candidate.clone());
        candidate
    }
}

/// `/ \ : * ? " < > |` and ASCII control characters become `_`; blank names become "device".
pub fn sanitize_device(device: &str) -> String {
    let replaced: String = device
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if (c as u32) < 0x20 || c as u32 == 0x7f => '_',
            c => c,
        })
        .collect();
    let trimmed = replaced.trim_matches(|c: char| c <= ' ' || c.is_whitespace());
    if trimmed.is_empty() {
        "device".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Lazy hashing: a local file is hashed only when its MD5 can change the plan. Without a hash the planner stays
/// safe: it treats the file as modified, which at worst produces a keep-both conflict instead of a link.
pub fn local_paths_needing_hash(
    local: &[LocalEntry],
    remote: &[RemoteEntry],
    base: Option<&BaseSnapshot>,
) -> HashSet<RelPath> {
    let base_by_path: HashMap<&RelPath, _> = base
        .map(|b| b.entries.iter().map(|e| (&e.path, e)).collect())
        .unwrap_or_default();
    let remote_files: HashSet<&RelPath> = remote
        .iter()
        .filter(|r| !r.is_folder)
        .map(|r| &r.path)
        .collect();
    let local_paths: HashSet<&RelPath> = local.iter().map(|l| &l.path).collect();
    let missing_base_sizes: HashSet<i64> = base_by_path
        .values()
        .filter(|b| !b.is_folder && !local_paths.contains(&b.path))
        .map(|b| b.local_size)
        .collect();

    local
        .iter()
        .filter(|e| !e.is_folder && e.md5.is_none())
        .filter(|e| match base_by_path.get(&e.path) {
            // Metadata changed: is it a real edit or only a touch?
            Some(b) => e.size != b.local_size || e.last_modified != b.local_last_modified,
            // Both sides new at the same path: link or conflict.
            None if remote_files.contains(&e.path) => true,
            // Possible rename of a base file that disappeared.
            None => missing_base_sizes.contains(&e.size),
        })
        .map(|e| e.path.clone())
        .collect()
}
