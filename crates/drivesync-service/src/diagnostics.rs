//! "Export logs": one zip with the log files, the activity log and a summary of each folder, for a bug report.
//! Folder locations, the home folder and the account are always replaced; with `hide_names`, file and folder
//! names are replaced too (each by a short stable code, keeping the extension).

use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};

use drivesync_core::{StoreError, StoreResult};
use drivesync_db::SyncPair;
use zip::write::SimpleFileOptions;

use crate::app::App;

/// Replaces private details in text written to the export.
pub struct Redactor {
    /// (absolute local folder, its stand-in), longest first.
    roots: Vec<(String, String)>,
    home: Option<String>,
    account: Option<String>,
    hide_names: bool,
}

/// FNV-1a: stable across runs and machines, so the same name gets the same code in every file of the export.
fn code(text: &str) -> String {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in text.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{:08x}", h >> 32)
}

/// Ends a path written in a log line: whitespace or punctuation that never ends a real path in our messages.
fn ends_path(c: char) -> bool {
    c.is_whitespace() || matches!(c, '"' | '\'' | ')' | ']' | ',' | ';' | ':')
}

impl Redactor {
    pub fn new(
        pairs: &[SyncPair],
        home: Option<String>,
        account: Option<String>,
        hide_names: bool,
    ) -> Self {
        let mut roots: Vec<(String, String)> = pairs
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let shown = if hide_names {
                    format!("<folder {}>", i + 1)
                } else {
                    format!("<{}>", p.name)
                };
                (p.local_path.trim_end_matches('/').to_string(), shown)
            })
            .filter(|(root, _)| !root.is_empty())
            .collect();
        roots.sort_by_key(|(root, _)| std::cmp::Reverse(root.len()));
        Redactor {
            roots,
            home: home
                .map(|h| h.trim_end_matches('/').to_string())
                .filter(|h| !h.is_empty()),
            account: account.filter(|a| !a.is_empty()),
            hide_names,
        }
    }

    /// One file or folder name.
    pub fn name(&self, name: &str) -> String {
        if !self.hide_names || name.is_empty() {
            return name.to_string();
        }
        match name.rsplit_once('.') {
            Some((stem, ext)) if !stem.is_empty() && !ext.is_empty() && ext.len() <= 8 => {
                format!("{}.{ext}", code(name))
            }
            _ => code(name),
        }
    }

    /// A path inside a synced folder ("a/b/c.txt").
    pub fn rel_path(&self, path: &str) -> String {
        path.split('/')
            .map(|part| self.name(part))
            .collect::<Vec<_>>()
            .join("/")
    }

    /// Free text: log lines, error details.
    pub fn text(&self, text: &str) -> String {
        let mut out = text.to_string();
        for (root, shown) in &self.roots {
            out = self.replace_path(&out, root, shown);
        }
        if let Some(home) = &self.home {
            out = self.replace_path(&out, home, "~");
        }
        if let Some(account) = &self.account {
            out = out.replace(account.as_str(), "<account>");
        }
        out
    }

    /// Replaces `prefix` where it starts a path; with `hide_names`, the rest of that path too.
    fn replace_path(&self, text: &str, prefix: &str, shown: &str) -> String {
        let mut out = String::with_capacity(text.len());
        let mut rest = text;
        while let Some(at) = rest.find(prefix) {
            let after = &rest[at + prefix.len()..];
            // "/home/ann" must not match inside "/home/anna".
            if after
                .chars()
                .next()
                .is_some_and(|c| !ends_path(c) && c != '/')
            {
                out.push_str(&rest[..at + prefix.len()]);
                rest = after;
                continue;
            }
            out.push_str(&rest[..at]);
            out.push_str(shown);
            let tail_len = after.find(ends_path).unwrap_or(after.len());
            let tail = &after[..tail_len];
            if self.hide_names {
                out.push_str(&self.rel_path(tail));
            } else {
                out.push_str(tail);
            }
            rest = &after[tail_len..];
        }
        out.push_str(rest);
        out
    }
}

fn csv(fields: &[&str]) -> String {
    let quoted: Vec<String> = fields
        .iter()
        .map(|f| {
            if f.contains([',', '"', '\n', '\r']) {
                format!("\"{}\"", f.replace('"', "\"\""))
            } else {
                f.to_string()
            }
        })
        .collect();
    quoted.join(",") + "\n"
}

fn time(ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|t| t.to_rfc3339())
        .unwrap_or_default()
}

/// "drive-sync-logs-2026-11-25.zip"
pub fn default_export_name() -> String {
    format!(
        "drive-sync-logs-{}.zip",
        chrono::Local::now().format("%Y-%m-%d")
    )
}

fn zip_err(e: impl std::fmt::Display) -> StoreError {
    StoreError::io(format!("can't write the export: {e}"))
}

impl App {
    /// Writes the export to `dest` (a temp file renamed at the end, so a failure leaves nothing half-written).
    pub fn export_diagnostics(&self, dest: &Path, hide_names: bool) -> StoreResult<()> {
        let pairs = self.pairs()?;
        let settings = self.settings();
        let r = Redactor::new(
            &pairs,
            std::env::var("HOME").ok(),
            settings.account_email.clone(),
            hide_names,
        );
        let part = PathBuf::from(format!("{}.part", dest.display()));
        let result = self.write_export(&part, &pairs, &r);
        match result.and_then(|()| fs::rename(&part, dest).map_err(zip_err)) {
            Ok(()) => Ok(()),
            Err(e) => {
                let _ = fs::remove_file(&part);
                Err(e)
            }
        }
    }

    fn write_export(&self, path: &Path, pairs: &[SyncPair], r: &Redactor) -> StoreResult<()> {
        let file = File::create(path).map_err(zip_err)?;
        let mut zip = zip::ZipWriter::new(BufWriter::new(file));
        let opts =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);

        zip.start_file("about.txt", opts).map_err(zip_err)?;
        let about = format!(
            "Drive Sync {}\nOS: {} {}\nFolders: {}\nFile and folder names hidden: {}\n",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            std::env::consts::ARCH,
            pairs.len(),
            if r.hide_names { "yes" } else { "no" },
        );
        zip.write_all(about.as_bytes()).map_err(zip_err)?;

        zip.start_file("folders.csv", opts).map_err(zip_err)?;
        zip.write_all(
            csv(&[
                "folder",
                "enabled",
                "status",
                "detail",
                "direction",
                "conflicts",
                "mirror_deletions",
                "has_base",
                "synced_paths",
                "last_sync",
            ])
            .as_bytes(),
        )
        .map_err(zip_err)?;
        for (i, p) in pairs.iter().enumerate() {
            let name = if r.hide_names {
                format!("folder {}", i + 1)
            } else {
                p.name.clone()
            };
            let paths = self.db.base_paths(&p.id).map(|v| v.len()).unwrap_or(0);
            let row = csv(&[
                &name,
                &p.enabled.to_string(),
                &format!("{:?}", p.status),
                &r.text(p.status_detail.as_deref().unwrap_or("")),
                &format!("{:?}", p.settings.direction),
                &format!("{:?}", p.settings.conflict_policy),
                &p.settings.mirror_deletions.to_string(),
                &p.has_base.to_string(),
                &paths.to_string(),
                &p.last_sync_at.map(time).unwrap_or_default(),
            ]);
            zip.write_all(row.as_bytes()).map_err(zip_err)?;
        }

        zip.start_file("activity.csv", opts).map_err(zip_err)?;
        zip.write_all(csv(&["time", "folder", "kind", "path", "detail"]).as_bytes())
            .map_err(zip_err)?;
        let index: std::collections::HashMap<&str, usize> = pairs
            .iter()
            .enumerate()
            .map(|(i, p)| (p.id.as_str(), i))
            .collect();
        for a in self.db.activity(None, 20_000)? {
            let folder = match index.get(a.pair_id.as_str()) {
                Some(&i) if r.hide_names => format!("folder {}", i + 1),
                Some(&i) => pairs[i].name.clone(),
                None => "(removed)".into(),
            };
            let mut detail = r.text(a.detail.as_deref().unwrap_or(""));
            if r.hide_names
                && let Some(path) = &a.path
            {
                // Details name the file itself or its conflict copy.
                for part in path.split('/').filter(|p| !p.is_empty()) {
                    detail = detail.replace(part, &r.name(part));
                }
            }
            let row = csv(&[
                &time(a.time),
                &folder,
                &format!("{:?}", a.kind),
                &a.path.as_deref().map(|p| r.rel_path(p)).unwrap_or_default(),
                &detail,
            ]);
            zip.write_all(row.as_bytes()).map_err(zip_err)?;
        }

        let mut logs: Vec<PathBuf> = fs::read_dir(&self.dirs.logs)
            .map(|d| {
                d.flatten()
                    .map(|e| e.path())
                    .filter(|p| p.is_file())
                    .collect()
            })
            .unwrap_or_default();
        logs.sort();
        for log in logs {
            let Some(name) = log.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let Ok(bytes) = fs::read(&log) else {
                continue;
            };
            zip.start_file(format!("logs/{name}"), opts)
                .map_err(zip_err)?;
            zip.write_all(r.text(&String::from_utf8_lossy(&bytes)).as_bytes())
                .map_err(zip_err)?;
        }

        let mut out = zip.finish().map_err(zip_err)?;
        out.flush().map_err(zip_err)?;
        Ok(())
    }
}
