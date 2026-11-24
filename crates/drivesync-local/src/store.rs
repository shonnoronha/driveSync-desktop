//! `LocalStore` on the computer's file system.

use std::fs::{self, File, Metadata};
use std::io::{BufWriter, ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use drivesync_core::plan::{RECYCLE_FOLDER, TEMP_SUFFIX};
use drivesync_core::{
    CancelFlag, LocalEntry, LocalStore, RelPath, Snapshot, StoreError, StoreResult,
};
use md5::{Digest, Md5};

/// Desktop junk that is never synced (on top of the engine's own ignore rules).
pub fn is_desktop_junk(name: &str) -> bool {
    matches!(
        name,
        ".DS_Store" | "Thumbs.db" | "desktop.ini" | ".directory" | "4913" | "Icon\r"
    ) || (name.starts_with(".~lock.") && name.ends_with('#'))
        || name.starts_with(".goutputstream-")
        || name.ends_with(".swp")
        || name.ends_with(".swx")
        || name.ends_with(".kate-swp")
}

/// Identity of the volume a folder lives on, so an unmounted drive is "unavailable", never "empty".
pub fn volume_id(path: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        fs::metadata(path).ok().map(|m| m.dev())
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

fn mtime_ms(meta: &Metadata) -> i64 {
    meta.modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn file_key(meta: &Metadata) -> Option<String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Some(format!("{}:{}", meta.dev(), meta.ino()))
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        None
    }
}

fn io_err(what: &str, path: &Path, e: std::io::Error) -> StoreError {
    StoreError::io(format!("{what} {}: {e}", path.display()))
}

/// Names the local file system cannot hold are rejected before anything is written (never a silent rename).
fn check_name(name: &str) -> StoreResult<()> {
    let bad = name.is_empty() || name.contains('\0') || name.len() > 255;
    #[cfg(windows)]
    let bad = bad
        || name
            .chars()
            .any(|c| "<>:\"/\\|?*".contains(c) || (c as u32) < 0x20)
        || name.ends_with(['.', ' '])
        || {
            let stem = name.split('.').next().unwrap_or("").to_ascii_uppercase();
            matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
                || ((stem.starts_with("COM") || stem.starts_with("LPT"))
                    && stem.len() == 4
                    && stem.as_bytes()[3].is_ascii_digit())
        };
    if bad {
        Err(StoreError::io(format!(
            "this computer cannot store a file named {name:?}"
        )))
    } else {
        Ok(())
    }
}

/// The local side of ONE pair, rooted at a folder on this computer.
///
/// - Scans never follow symbolic links; links and special files are skipped (and never deleted).
/// - A missing or unreadable root, a root on another volume than when the folder was added (unmounted drive), or
///   an unreadable subfolder makes the scan `Unavailable`, so the pair pauses (rule 1).
/// - Downloads go to a hidden temp file in the target folder, are flushed to disk, then renamed (rule 6).
/// - Deletes move into `.drivesync-recycle/` at the pair root, like the phone (rule 10).
pub struct FsLocalStore {
    root: PathBuf,
    volume: Option<u64>,
    cancel: CancelFlag,
}

impl FsLocalStore {
    /// `volume` is [`volume_id`] of the root when the folder was added; `None` skips the check.
    pub fn new(root: impl Into<PathBuf>, volume: Option<u64>, cancel: CancelFlag) -> Self {
        FsLocalStore {
            root: root.into(),
            volume,
            cancel,
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn abs(&self, path: &RelPath) -> PathBuf {
        let mut p = self.root.clone();
        for segment in path.segments() {
            p.push(segment);
        }
        p
    }

    fn check_root(&self) -> Result<(), String> {
        match fs::metadata(&self.root) {
            Err(e) if e.kind() == ErrorKind::NotFound => {
                return Err("The folder no longer exists on this computer".into());
            }
            Err(e) => return Err(format!("The folder can't be read: {e}")),
            Ok(m) if !m.is_dir() => return Err("The folder's path is no longer a folder".into()),
            Ok(_) => {}
        }
        if let (Some(expected), Some(now)) = (self.volume, volume_id(&self.root))
            && expected != now
        {
            return Err("The drive that holds this folder is not connected".into());
        }
        if let Err(e) = fs::read_dir(&self.root) {
            return Err(format!("The folder can't be read: {e}"));
        }
        Ok(())
    }

    fn entry(&self, path: &RelPath, meta: &Metadata) -> LocalEntry {
        LocalEntry {
            path: path.clone(),
            is_folder: meta.is_dir(),
            size: if meta.is_dir() { 0 } else { meta.len() as i64 },
            last_modified: if meta.is_dir() { 0 } else { mtime_ms(meta) },
            md5: None,
            document_id: file_key(meta),
        }
    }

    fn walk(
        &self,
        dir: &Path,
        rel: Option<&RelPath>,
        out: &mut Vec<LocalEntry>,
    ) -> Result<(), String> {
        self.cancel.check().map_err(|e| e.message)?;
        let reader = match fs::read_dir(dir) {
            Ok(r) => r,
            // Vanished during the scan: its files really are gone.
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
            Err(e) => {
                return Err(format!(
                    "A subfolder can't be read ({}): {e}",
                    dir.display()
                ));
            }
        };
        for item in reader {
            let item = item.map_err(|e| format!("Reading {} failed: {e}", dir.display()))?;
            let Ok(name) = item.file_name().into_string() else {
                continue;
            }; // Not valid UTF-8: not syncable.
            if is_desktop_junk(&name) {
                continue;
            }
            let Ok(path) = (match rel {
                Some(r) => RelPath::parse(&format!("{r}/{name}")),
                None => RelPath::parse(&name),
            }) else {
                continue;
            };
            let meta = match fs::symlink_metadata(item.path()) {
                Ok(m) => m,
                Err(e) if e.kind() == ErrorKind::NotFound => continue,
                Err(e) => return Err(format!("{} can't be read: {e}", item.path().display())),
            };
            let kind = meta.file_type();
            if kind.is_symlink() || !(kind.is_file() || kind.is_dir()) {
                continue;
            }
            out.push(self.entry(&path, &meta));
            if kind.is_dir() {
                self.walk(&item.path(), Some(&path), out)?;
            }
        }
        Ok(())
    }

    fn require_parent(&self, path: &RelPath) -> StoreResult<()> {
        let parent = path
            .parent()
            .map(|p| self.abs(&p))
            .unwrap_or_else(|| self.root.clone());
        match fs::metadata(&parent) {
            Ok(m) if m.is_dir() => Ok(()),
            _ => Err(StoreError::io(format!(
                "parent folder missing: {}",
                parent.display()
            ))),
        }
    }

    fn recycle_target(&self, path: &RelPath) -> RelPath {
        let mut candidate = RelPath::of(&format!("{RECYCLE_FOLDER}/{path}"));
        let mut n = 2;
        while fs::symlink_metadata(self.abs(&candidate)).is_ok() {
            candidate = RelPath::of(&format!("{RECYCLE_FOLDER}/{path} ({n})"));
            n += 1;
        }
        candidate
    }
}

impl LocalStore for FsLocalStore {
    fn scan(&self) -> StoreResult<Snapshot<LocalEntry>> {
        if let Err(reason) = self.check_root() {
            return Ok(Snapshot::Unavailable(reason));
        }
        let mut out = Vec::new();
        match self.walk(&self.root.clone(), None, &mut out) {
            Ok(()) => Ok(Snapshot::Available(out)),
            Err(_) if self.cancel.is_cancelled() => Err(StoreError::cancelled()),
            Err(reason) => Ok(Snapshot::Unavailable(reason)),
        }
    }

    fn stat(&self, path: &RelPath) -> StoreResult<Option<LocalEntry>> {
        let abs = self.abs(path);
        match fs::symlink_metadata(&abs) {
            Ok(m) if m.file_type().is_symlink() => Err(StoreError::io(format!(
                "{} is a symbolic link",
                abs.display()
            ))),
            Ok(m) => Ok(Some(self.entry(path, &m))),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(io_err("stat", &abs, e)),
        }
    }

    fn md5(&self, path: &RelPath) -> StoreResult<String> {
        let abs = self.abs(path);
        let mut file = File::open(&abs).map_err(|e| io_err("open", &abs, e))?;
        let mut hasher = Md5::new();
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            self.cancel.check()?;
            let n = file.read(&mut buf).map_err(|e| io_err("read", &abs, e))?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        Ok(hasher
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect())
    }

    fn open(&self, path: &RelPath) -> StoreResult<Box<dyn Read + Send>> {
        let abs = self.abs(path);
        let file = File::open(&abs).map_err(|e| io_err("open", &abs, e))?;
        Ok(Box::new(file))
    }

    fn write_temp(
        &self,
        temp: &RelPath,
        write: &mut dyn FnMut(&mut dyn Write) -> StoreResult<()>,
    ) -> StoreResult<LocalEntry> {
        self.require_parent(temp)?;
        let abs = self.abs(temp);
        let file = File::create(&abs).map_err(|e| io_err("create", &abs, e))?;
        let mut out = BufWriter::with_capacity(256 * 1024, file);
        write(&mut out)?;
        let file = out
            .into_inner()
            .map_err(|e| io_err("write", &abs, e.into_error()))?;
        file.sync_all().map_err(|e| io_err("flush", &abs, e))?;
        drop(file);
        let meta = fs::metadata(&abs).map_err(|e| io_err("stat", &abs, e))?;
        Ok(self.entry(temp, &meta))
    }

    fn commit_temp(
        &self,
        temp: &RelPath,
        target: &RelPath,
        recycle_existing: bool,
    ) -> StoreResult<LocalEntry> {
        check_name(target.name())?;
        let (from, to) = (self.abs(temp), self.abs(target));
        if recycle_existing && fs::symlink_metadata(&to).is_ok() {
            self.recycle(target)?;
        }
        fs::rename(&from, &to).map_err(|e| io_err("rename", &to, e))?;
        sync_dir(to.parent());
        let meta = fs::metadata(&to).map_err(|e| io_err("stat", &to, e))?;
        Ok(self.entry(target, &meta))
    }

    fn delete_temp(&self, temp: &RelPath) -> StoreResult<()> {
        if !temp.name().ends_with(TEMP_SUFFIX) {
            return Err(StoreError::io(format!(
                "refusing to delete {temp}: not a temp file"
            )));
        }
        let abs = self.abs(temp);
        match fs::remove_file(&abs) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
            Err(e) => Err(io_err("delete temp", &abs, e)),
        }
    }

    fn create_folder(&self, path: &RelPath) -> StoreResult<LocalEntry> {
        let abs = self.abs(path);
        if let Ok(m) = fs::symlink_metadata(&abs) {
            if m.is_dir() {
                return Ok(self.entry(path, &m));
            }
            return Err(StoreError::io(format!(
                "a file exists at {}",
                abs.display()
            )));
        }
        check_name(path.name())?;
        self.require_parent(path)?;
        fs::create_dir(&abs).map_err(|e| io_err("create folder", &abs, e))?;
        let meta = fs::metadata(&abs).map_err(|e| io_err("stat", &abs, e))?;
        Ok(self.entry(path, &meta))
    }

    fn move_to(&self, from: &RelPath, to: &RelPath) -> StoreResult<LocalEntry> {
        check_name(to.name())?;
        let (src, dst) = (self.abs(from), self.abs(to));
        if fs::symlink_metadata(&dst).is_ok() {
            return Err(StoreError::io(format!("{} already exists", dst.display())));
        }
        self.require_parent(to)?;
        fs::rename(&src, &dst).map_err(|e| io_err("move", &src, e))?;
        let meta = fs::metadata(&dst).map_err(|e| io_err("stat", &dst, e))?;
        Ok(self.entry(to, &meta))
    }

    fn recycle(&self, path: &RelPath) -> StoreResult<()> {
        let src = self.abs(path);
        fs::symlink_metadata(&src).map_err(|e| io_err("recycle", &src, e))?;
        let target = self.recycle_target(path);
        let dst = self.abs(&target);
        if let Some(parent) = dst.parent() {
            fs::create_dir_all(parent).map_err(|e| io_err("create recycle folder", parent, e))?;
        }
        fs::rename(&src, &dst).map_err(|e| io_err("recycle", &src, e))
    }
}

/// Makes a rename durable on Unix (best effort).
fn sync_dir(dir: Option<&Path>) {
    #[cfg(unix)]
    if let Some(d) = dir
        && let Ok(f) = File::open(d)
    {
        let _ = f.sync_all();
    }
    #[cfg(not(unix))]
    let _ = dir;
}
