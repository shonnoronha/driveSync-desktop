//! The SQLite database. Tables mirror the phone's Room schema (pairs, base_entries, activity, conflicts,
//! resolutions, skipped) so the two apps are easy to compare; pairs hold a local path instead of a SAF tree URI.

use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};

use drivesync_core::plan::{ConflictKind, ConflictResolution, SkipReason};
use drivesync_core::*;
use rusqlite::{Connection, OptionalExtension, Transaction, params};

/// One schema version per migration, so adding a migration can never leave this behind.
const SCHEMA_VERSION: i32 = MIGRATIONS.len() as i32;

const MIGRATIONS: &[&str] = &[
    // v1
    r#"
    CREATE TABLE pairs (
        id TEXT PRIMARY KEY,
        name TEXT NOT NULL,
        local_path TEXT NOT NULL,
        local_volume INTEGER,
        drive_folder_id TEXT NOT NULL,
        direction TEXT NOT NULL,
        conflict_policy TEXT NOT NULL,
        mirror_deletions INTEGER NOT NULL,
        mass_delete_min_files INTEGER NOT NULL,
        mass_delete_min_fraction REAL NOT NULL,
        enabled INTEGER NOT NULL,
        has_base INTEGER NOT NULL,
        status TEXT NOT NULL,
        status_detail TEXT,
        last_sync_at INTEGER,
        created_at INTEGER NOT NULL
    );
    CREATE TABLE base_entries (
        pair_id TEXT NOT NULL REFERENCES pairs(id) ON DELETE CASCADE,
        path TEXT NOT NULL,
        is_folder INTEGER NOT NULL,
        md5 TEXT,
        local_size INTEGER NOT NULL,
        local_last_modified INTEGER NOT NULL,
        remote_file_id TEXT,
        remote_version INTEGER NOT NULL,
        PRIMARY KEY (pair_id, path)
    );
    CREATE TABLE activity (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        pair_id TEXT NOT NULL REFERENCES pairs(id) ON DELETE CASCADE,
        time INTEGER NOT NULL,
        kind TEXT NOT NULL,
        path TEXT,
        detail TEXT
    );
    CREATE INDEX activity_pair_time ON activity(pair_id, time);
    CREATE TABLE conflicts (
        pair_id TEXT NOT NULL REFERENCES pairs(id) ON DELETE CASCADE,
        path TEXT NOT NULL,
        kind TEXT NOT NULL,
        resolution TEXT NOT NULL,
        conflict_copy TEXT,
        detected_at INTEGER NOT NULL,
        PRIMARY KEY (pair_id, path)
    );
    CREATE TABLE resolutions (
        pair_id TEXT NOT NULL REFERENCES pairs(id) ON DELETE CASCADE,
        path TEXT NOT NULL,
        policy TEXT NOT NULL,
        PRIMARY KEY (pair_id, path)
    );
    CREATE TABLE skipped (
        pair_id TEXT NOT NULL REFERENCES pairs(id) ON DELETE CASCADE,
        path TEXT NOT NULL,
        reason TEXT NOT NULL,
        PRIMARY KEY (pair_id, path)
    );
    "#,
    // v2: private folders (NULL: a plain folder).
    r#"
    ALTER TABLE pairs ADD COLUMN vault_id TEXT;
    "#,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PairStatus {
    Idle,
    /// Folder unreachable or suddenly empty, sign-in needed, Drive full: only the user can fix it.
    NeedsAttention,
    /// The mass-delete guard tripped; the user must confirm the deletes.
    WaitingForConfirmation,
    /// The last run finished, but some files failed; they are retried on the next run.
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ActivityKind {
    Uploaded,
    Downloaded,
    Moved,
    FolderCreated,
    TrashedOnDrive,
    RecycledLocally,
    Conflict,
    Failed,
    Paused,
    WaitingForConfirmation,
}

/// A folder pair as the app sees it.
#[derive(Debug, Clone, PartialEq)]
pub struct SyncPair {
    pub id: String,
    pub name: String,
    pub local_path: String,
    pub local_volume: Option<u64>,
    pub drive_folder_id: String,
    pub settings: PairSettings,
    pub enabled: bool,
    pub has_base: bool,
    pub status: PairStatus,
    pub status_detail: Option<String>,
    pub last_sync_at: Option<i64>,
    pub created_at: i64,
    /// A private folder: the id of the key that opens it (docs/PRIVATE-FOLDERS.md).
    pub vault_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Activity {
    pub id: i64,
    pub pair_id: String,
    pub time: i64,
    pub kind: ActivityKind,
    pub path: Option<String>,
    pub detail: Option<String>,
}

/// A synced path as the Files screen shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BaseFile {
    pub path: String,
    pub is_folder: bool,
    pub remote_file_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredConflict {
    pub pair_id: String,
    pub path: String,
    pub kind: ConflictKind,
    pub resolution: ConflictResolution,
    pub conflict_copy: Option<String>,
    pub detected_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredSkip {
    pub pair_id: String,
    pub path: String,
    pub reason: SkipReason,
}

// ---- enum <-> text (stable names, the same as the phone's) ----

macro_rules! text_enum {
    ($t:ty { $($v:ident => $s:literal),* $(,)? }) => {
        impl EnumText for $t {
            fn text(&self) -> &'static str { match self { $(Self::$v => $s),* } }
            fn parse(s: &str) -> Self {
                match s { $($s => Self::$v,)* _ => panic!("unknown {} {s}", stringify!($t)) }
            }
        }
    };
}

pub trait EnumText: Sized {
    fn text(&self) -> &'static str;
    fn parse(s: &str) -> Self;
}

text_enum!(SyncDirection { TwoWay => "TWO_WAY", UploadOnly => "UPLOAD_ONLY", DownloadOnly => "DOWNLOAD_ONLY" });
text_enum!(ConflictPolicy { KeepBoth => "KEEP_BOTH", NewestWins => "NEWEST_WINS", LocalWins => "LOCAL_WINS", RemoteWins => "REMOTE_WINS", Ask => "ASK" });
text_enum!(PairStatus { Idle => "IDLE", NeedsAttention => "NEEDS_ATTENTION", WaitingForConfirmation => "WAITING_FOR_CONFIRMATION", Error => "ERROR" });
text_enum!(ActivityKind {
    Uploaded => "UPLOADED", Downloaded => "DOWNLOADED", Moved => "MOVED", FolderCreated => "FOLDER_CREATED",
    TrashedOnDrive => "TRASHED_ON_DRIVE", RecycledLocally => "RECYCLED_LOCALLY", Conflict => "CONFLICT", Failed => "FAILED",
    Paused => "PAUSED", WaitingForConfirmation => "WAITING_FOR_CONFIRMATION",
});
text_enum!(ConflictKind {
    BothModified => "BOTH_MODIFIED", BothNew => "BOTH_NEW", LocalModifiedRemoteDeleted => "LOCAL_MODIFIED_REMOTE_DELETED",
    LocalDeletedRemoteModified => "LOCAL_DELETED_REMOTE_MODIFIED", DestinationModified => "DESTINATION_MODIFIED",
    DuplicateRemoteName => "DUPLICATE_REMOTE_NAME", TypeMismatch => "TYPE_MISMATCH",
});
text_enum!(ConflictResolution { KeptBoth => "KEPT_BOTH", LocalWon => "LOCAL_WON", RemoteWon => "REMOTE_WON", KeptModified => "KEPT_MODIFIED", Pending => "PENDING" });
text_enum!(SkipReason { GoogleNative => "GOOGLE_NATIVE", DuplicateRemoteName => "DUPLICATE_REMOTE_NAME" });

fn db_err(e: rusqlite::Error) -> StoreError {
    StoreError::io(format!("database: {e}"))
}

/// One database for the whole app. Access is serialized; every write that must be atomic uses a transaction.
pub struct Db {
    conn: Mutex<Connection>,
}

pub type DbResult<T> = StoreResult<T>;

impl Db {
    pub fn open(path: &Path) -> DbResult<Arc<Db>> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| StoreError::io(format!("can't create {}: {e}", parent.display())))?;
        }
        let conn = Connection::open(path).map_err(db_err)?;
        conn.pragma_update(None, "journal_mode", "WAL")
            .map_err(db_err)?;
        Self::setup(conn)
    }

    pub fn open_in_memory() -> DbResult<Arc<Db>> {
        Self::setup(Connection::open_in_memory().map_err(db_err)?)
    }

    fn setup(conn: Connection) -> DbResult<Arc<Db>> {
        conn.pragma_update(None, "foreign_keys", "ON")
            .map_err(db_err)?;
        conn.pragma_update(None, "synchronous", "NORMAL")
            .map_err(db_err)?;
        let version: i32 = conn
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .map_err(db_err)?;
        if version > SCHEMA_VERSION {
            return Err(StoreError::io(format!(
                "the database was written by a newer Drive Sync (schema {version}); please update the app"
            )));
        }
        for (i, sql) in MIGRATIONS.iter().enumerate().skip(version as usize) {
            conn.execute_batch(&format!(
                "BEGIN; {sql}; PRAGMA user_version = {}; COMMIT;",
                i + 1
            ))
            .map_err(db_err)?;
        }
        Ok(Arc::new(Db {
            conn: Mutex::new(conn),
        }))
    }

    pub fn conn(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn schema_version(&self) -> i32 {
        self.conn()
            .pragma_query_value(None, "user_version", |r| r.get(0))
            .unwrap_or(0)
    }

    pub fn tx<T>(&self, f: impl FnOnce(&Transaction<'_>) -> rusqlite::Result<T>) -> DbResult<T> {
        let mut conn = self.conn();
        let tx = conn.transaction().map_err(db_err)?;
        let value = f(&tx).map_err(db_err)?;
        tx.commit().map_err(db_err)?;
        Ok(value)
    }

    // ---- Pairs ----

    pub fn insert_pair(&self, pair: &SyncPair) -> DbResult<()> {
        let s = &pair.settings;
        self.conn()
            .execute(
                "INSERT INTO pairs (id, name, local_path, local_volume, drive_folder_id, direction, conflict_policy,
                 mirror_deletions, mass_delete_min_files, mass_delete_min_fraction, enabled, has_base, status,
                 status_detail, last_sync_at, created_at, vault_id) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17)",
                params![
                    pair.id,
                    pair.name,
                    pair.local_path,
                    pair.local_volume.map(|v| v as i64),
                    pair.drive_folder_id,
                    s.direction.text(),
                    s.conflict_policy.text(),
                    s.mirror_deletions,
                    s.mass_delete_guard.min_files as i64,
                    s.mass_delete_guard.min_fraction,
                    pair.enabled,
                    pair.has_base,
                    pair.status.text(),
                    pair.status_detail,
                    pair.last_sync_at,
                    pair.created_at,
                    pair.vault_id
                ],
            )
            .map_err(db_err)?;
        Ok(())
    }

    fn row_to_pair(r: &rusqlite::Row<'_>) -> rusqlite::Result<SyncPair> {
        let direction: String = r.get("direction")?;
        let policy: String = r.get("conflict_policy")?;
        let status: String = r.get("status")?;
        let volume: Option<i64> = r.get("local_volume")?;
        Ok(SyncPair {
            id: r.get("id")?,
            name: r.get("name")?,
            local_path: r.get("local_path")?,
            local_volume: volume.map(|v| v as u64),
            drive_folder_id: r.get("drive_folder_id")?,
            settings: PairSettings {
                direction: SyncDirection::parse(&direction),
                conflict_policy: ConflictPolicy::parse(&policy),
                mirror_deletions: r.get("mirror_deletions")?,
                mass_delete_guard: MassDeleteGuard {
                    min_files: r.get::<_, i64>("mass_delete_min_files")? as usize,
                    min_fraction: r.get("mass_delete_min_fraction")?,
                },
            },
            enabled: r.get("enabled")?,
            has_base: r.get("has_base")?,
            status: PairStatus::parse(&status),
            status_detail: r.get("status_detail")?,
            last_sync_at: r.get("last_sync_at")?,
            created_at: r.get("created_at")?,
            vault_id: r.get("vault_id")?,
        })
    }

    pub fn pairs(&self) -> DbResult<Vec<SyncPair>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare("SELECT * FROM pairs ORDER BY created_at, id")
            .map_err(db_err)?;
        let rows = stmt.query_map([], Self::row_to_pair).map_err(db_err)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(db_err)
    }

    pub fn pair(&self, id: &str) -> DbResult<Option<SyncPair>> {
        self.conn()
            .query_row("SELECT * FROM pairs WHERE id = ?1", [id], Self::row_to_pair)
            .optional()
            .map_err(db_err)
    }

    pub fn update_pair_settings(&self, id: &str, name: &str, s: &PairSettings) -> DbResult<()> {
        self.conn()
            .execute(
                "UPDATE pairs SET name=?2, direction=?3, conflict_policy=?4, mirror_deletions=?5,
                 mass_delete_min_files=?6, mass_delete_min_fraction=?7 WHERE id=?1",
                params![
                    id,
                    name,
                    s.direction.text(),
                    s.conflict_policy.text(),
                    s.mirror_deletions,
                    s.mass_delete_guard.min_files as i64,
                    s.mass_delete_guard.min_fraction
                ],
            )
            .map_err(db_err)?;
        Ok(())
    }

    pub fn set_enabled(&self, id: &str, enabled: bool) -> DbResult<()> {
        self.conn()
            .execute(
                "UPDATE pairs SET enabled=?2 WHERE id=?1",
                params![id, enabled],
            )
            .map_err(db_err)?;
        Ok(())
    }

    pub fn set_status(&self, id: &str, status: PairStatus, detail: Option<&str>) -> DbResult<()> {
        self.conn()
            .execute(
                "UPDATE pairs SET status=?2, status_detail=?3 WHERE id=?1",
                params![id, status.text(), detail],
            )
            .map_err(db_err)?;
        Ok(())
    }

    pub fn set_last_sync(&self, id: &str, at: i64) -> DbResult<()> {
        self.conn()
            .execute(
                "UPDATE pairs SET last_sync_at=?2 WHERE id=?1",
                params![id, at],
            )
            .map_err(db_err)?;
        Ok(())
    }

    /// Points the pair at another local folder or Drive folder. Drops the base: the next run only merges, so it
    /// can never delete anything (rule 7).
    pub fn relink(
        &self,
        id: &str,
        local_path: Option<(&str, Option<u64>)>,
        drive_folder_id: Option<&str>,
    ) -> DbResult<()> {
        self.tx(|tx| {
            if let Some((path, volume)) = local_path {
                tx.execute(
                    "UPDATE pairs SET local_path=?2, local_volume=?3 WHERE id=?1",
                    params![id, path, volume.map(|v| v as i64)],
                )?;
            }
            if let Some(folder) = drive_folder_id {
                tx.execute(
                    "UPDATE pairs SET drive_folder_id=?2 WHERE id=?1",
                    params![id, folder],
                )?;
            }
            tx.execute("DELETE FROM base_entries WHERE pair_id=?1", [id])?;
            tx.execute(
                "UPDATE pairs SET has_base=0, status='IDLE', status_detail=NULL WHERE id=?1",
                [id],
            )?;
            Ok(())
        })
    }

    /// Removes the pair and its rows. Files on either side are never touched.
    pub fn delete_pair(&self, id: &str) -> DbResult<()> {
        self.conn()
            .execute("DELETE FROM pairs WHERE id=?1", [id])
            .map_err(db_err)?;
        Ok(())
    }

    // ---- Base snapshot ----

    pub fn load_base(&self, pair_id: &str) -> DbResult<Option<BaseSnapshot>> {
        let conn = self.conn();
        let has_base: Option<bool> = conn
            .query_row("SELECT has_base FROM pairs WHERE id=?1", [pair_id], |r| {
                r.get(0)
            })
            .optional()
            .map_err(db_err)?;
        if has_base != Some(true) {
            return Ok(None);
        }
        let mut stmt = conn
            .prepare("SELECT path, is_folder, md5, local_size, local_last_modified, remote_file_id, remote_version FROM base_entries WHERE pair_id=?1")
            .map_err(db_err)?;
        let rows = stmt
            .query_map([pair_id], |r| {
                let path: String = r.get(0)?;
                Ok(BaseEntry {
                    path: RelPath::of(&path),
                    is_folder: r.get(1)?,
                    md5: r.get(2)?,
                    local_size: r.get(3)?,
                    local_last_modified: r.get(4)?,
                    remote_file_id: r.get(5)?,
                    remote_version: r.get(6)?,
                })
            })
            .map_err(db_err)?;
        let mut entries = rows.collect::<rusqlite::Result<Vec<_>>>().map_err(db_err)?;
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(Some(BaseSnapshot { entries }))
    }

    /// One path's base entry (no matter whether the pair has a base yet).
    pub fn base_entry(&self, pair_id: &str, path: &RelPath) -> DbResult<Option<BaseEntry>> {
        self.conn()
            .query_row(
                "SELECT is_folder, md5, local_size, local_last_modified, remote_file_id, remote_version
                 FROM base_entries WHERE pair_id=?1 AND path=?2",
                params![pair_id, path.as_str()],
                |r| {
                    Ok(BaseEntry {
                        path: path.clone(),
                        is_folder: r.get(0)?,
                        md5: r.get(1)?,
                        local_size: r.get(2)?,
                        local_last_modified: r.get(3)?,
                        remote_file_id: r.get(4)?,
                        remote_version: r.get(5)?,
                    })
                },
            )
            .optional()
            .map_err(db_err)
    }

    /// Rule 2 (echo suppression): one action's base updates and the "has base" mark in ONE transaction.
    pub fn commit_base(&self, pair_id: &str, updates: &[BaseUpdate]) -> DbResult<()> {
        self.tx(|tx| {
            for u in updates {
                match u {
                    BaseUpdate::Put(e) => {
                        tx.execute(
                            "INSERT OR REPLACE INTO base_entries (pair_id, path, is_folder, md5, local_size,
                             local_last_modified, remote_file_id, remote_version) VALUES (?1,?2,?3,?4,?5,?6,?7,?8)",
                            params![pair_id, e.path.as_str(), e.is_folder, e.md5, e.local_size, e.local_last_modified, e.remote_file_id, e.remote_version],
                        )?;
                    }
                    BaseUpdate::Remove(p) => {
                        tx.execute("DELETE FROM base_entries WHERE pair_id=?1 AND path=?2", params![pair_id, p.as_str()])?;
                    }
                }
            }
            tx.execute("UPDATE pairs SET has_base=1 WHERE id=?1", [pair_id])?;
            Ok(())
        })
    }

    pub fn base_paths(&self, pair_id: &str) -> DbResult<Vec<(String, bool)>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare("SELECT path, is_folder FROM base_entries WHERE pair_id=?1 ORDER BY path")
            .map_err(db_err)?;
        let rows = stmt
            .query_map([pair_id], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(db_err)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(db_err)
    }

    /// Every synced path with its kind and Drive file id (the Files screen).
    pub fn base_files(&self, pair_id: &str) -> DbResult<Vec<BaseFile>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare(
                "SELECT path, is_folder, remote_file_id FROM base_entries WHERE pair_id=?1 ORDER BY path",
            )
            .map_err(db_err)?;
        let rows = stmt
            .query_map([pair_id], |r| {
                Ok(BaseFile {
                    path: r.get(0)?,
                    is_folder: r.get(1)?,
                    remote_file_id: r.get(2)?,
                })
            })
            .map_err(db_err)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(db_err)
    }

    // ---- Activity ----

    pub fn insert_activity(
        &self,
        rows: &[(String, i64, ActivityKind, Option<String>, Option<String>)],
    ) -> DbResult<()> {
        self.tx(|tx| {
            for (pair, time, kind, path, detail) in rows {
                tx.execute(
                    "INSERT INTO activity (pair_id, time, kind, path, detail) VALUES (?1,?2,?3,?4,?5)",
                    params![pair, time, kind.text(), path, detail],
                )?;
            }
            Ok(())
        })
    }

    /// Newest first. `pair_id = None` for every pair.
    pub fn activity(&self, pair_id: Option<&str>, limit: usize) -> DbResult<Vec<Activity>> {
        let conn = self.conn();
        let sql = "SELECT id, pair_id, time, kind, path, detail FROM activity WHERE (?1 IS NULL OR pair_id = ?1) ORDER BY time DESC, id DESC LIMIT ?2";
        let mut stmt = conn.prepare(sql).map_err(db_err)?;
        let rows = stmt
            .query_map(params![pair_id, limit as i64], |r| {
                let kind: String = r.get(3)?;
                Ok(Activity {
                    id: r.get(0)?,
                    pair_id: r.get(1)?,
                    time: r.get(2)?,
                    kind: ActivityKind::parse(&kind),
                    path: r.get(4)?,
                    detail: r.get(5)?,
                })
            })
            .map_err(db_err)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(db_err)
    }

    /// The latest uploads and downloads across every pair, newest first (the tray's "Recent files").
    pub fn recent_transfers(&self, limit: usize) -> DbResult<Vec<Activity>> {
        let conn = self.conn();
        let sql = "SELECT id, pair_id, time, kind, path, detail FROM activity WHERE kind IN ('UPLOADED', 'DOWNLOADED') AND path IS NOT NULL ORDER BY time DESC, id DESC LIMIT ?1";
        let mut stmt = conn.prepare(sql).map_err(db_err)?;
        let rows = stmt
            .query_map(params![limit as i64], |r| {
                let kind: String = r.get(3)?;
                Ok(Activity {
                    id: r.get(0)?,
                    pair_id: r.get(1)?,
                    time: r.get(2)?,
                    kind: ActivityKind::parse(&kind),
                    path: r.get(4)?,
                    detail: r.get(5)?,
                })
            })
            .map_err(db_err)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(db_err)
    }

    pub fn prune_activity(&self, older_than: i64) -> DbResult<usize> {
        self.conn()
            .execute("DELETE FROM activity WHERE time < ?1", [older_than])
            .map_err(db_err)
    }

    // ---- Conflicts, skipped, resolutions ----

    /// The latest run's conflicts and skipped files replace the previous ones.
    pub fn replace_pair_items(
        &self,
        pair_id: &str,
        conflicts: &[StoredConflict],
        skipped: &[StoredSkip],
    ) -> DbResult<()> {
        self.tx(|tx| {
            tx.execute("DELETE FROM conflicts WHERE pair_id=?1", [pair_id])?;
            tx.execute("DELETE FROM skipped WHERE pair_id=?1", [pair_id])?;
            for c in conflicts {
                tx.execute(
                    "INSERT OR REPLACE INTO conflicts (pair_id, path, kind, resolution, conflict_copy, detected_at) VALUES (?1,?2,?3,?4,?5,?6)",
                    params![pair_id, c.path, c.kind.text(), c.resolution.text(), c.conflict_copy, c.detected_at],
                )?;
            }
            for s in skipped {
                tx.execute(
                    "INSERT OR REPLACE INTO skipped (pair_id, path, reason) VALUES (?1,?2,?3)",
                    params![pair_id, s.path, s.reason.text()],
                )?;
            }
            Ok(())
        })
    }

    pub fn conflicts(&self, pair_id: Option<&str>) -> DbResult<Vec<StoredConflict>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare("SELECT pair_id, path, kind, resolution, conflict_copy, detected_at FROM conflicts WHERE (?1 IS NULL OR pair_id=?1) ORDER BY pair_id, path")
            .map_err(db_err)?;
        let rows = stmt
            .query_map(params![pair_id], |r| {
                let (kind, res): (String, String) = (r.get(2)?, r.get(3)?);
                Ok(StoredConflict {
                    pair_id: r.get(0)?,
                    path: r.get(1)?,
                    kind: ConflictKind::parse(&kind),
                    resolution: ConflictResolution::parse(&res),
                    conflict_copy: r.get(4)?,
                    detected_at: r.get(5)?,
                })
            })
            .map_err(db_err)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(db_err)
    }

    pub fn skipped(&self, pair_id: &str) -> DbResult<Vec<StoredSkip>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare("SELECT pair_id, path, reason FROM skipped WHERE pair_id=?1 ORDER BY path")
            .map_err(db_err)?;
        let rows = stmt
            .query_map([pair_id], |r| {
                let reason: String = r.get(2)?;
                Ok(StoredSkip {
                    pair_id: r.get(0)?,
                    path: r.get(1)?,
                    reason: SkipReason::parse(&reason),
                })
            })
            .map_err(db_err)?;
        rows.collect::<rusqlite::Result<Vec<_>>>().map_err(db_err)
    }

    pub fn set_resolution(
        &self,
        pair_id: &str,
        path: &str,
        policy: ConflictPolicy,
    ) -> DbResult<()> {
        self.conn()
            .execute(
                "INSERT OR REPLACE INTO resolutions (pair_id, path, policy) VALUES (?1,?2,?3)",
                params![pair_id, path, policy.text()],
            )
            .map_err(db_err)?;
        Ok(())
    }

    pub fn resolutions(
        &self,
        pair_id: &str,
    ) -> DbResult<std::collections::HashMap<RelPath, ConflictPolicy>> {
        let conn = self.conn();
        let mut stmt = conn
            .prepare("SELECT path, policy FROM resolutions WHERE pair_id=?1")
            .map_err(db_err)?;
        let rows = stmt
            .query_map([pair_id], |r| {
                let (path, policy): (String, String) = (r.get(0)?, r.get(1)?);
                Ok((RelPath::of(&path), ConflictPolicy::parse(&policy)))
            })
            .map_err(db_err)?;
        rows.collect::<rusqlite::Result<_>>().map_err(db_err)
    }

    pub fn clear_resolutions(&self, pair_id: &str) -> DbResult<()> {
        self.conn()
            .execute("DELETE FROM resolutions WHERE pair_id=?1", [pair_id])
            .map_err(db_err)?;
        Ok(())
    }

    /// Sign-out: every row goes. Files stay put.
    pub fn clear_all(&self) -> DbResult<()> {
        self.conn()
            .execute_batch("DELETE FROM pairs;")
            .map_err(db_err)
    }
}

/// The engine's `BaseStore` for one pair, backed by [`Db`].
pub struct SqliteBaseStore {
    db: Arc<Db>,
    pair_id: String,
}

impl SqliteBaseStore {
    pub fn new(db: Arc<Db>, pair_id: impl Into<String>) -> Self {
        SqliteBaseStore {
            db,
            pair_id: pair_id.into(),
        }
    }
}

impl BaseStore for SqliteBaseStore {
    fn load(&self) -> StoreResult<Option<BaseSnapshot>> {
        self.db.load_base(&self.pair_id)
    }

    fn commit(&self, updates: &[BaseUpdate]) -> StoreResult<()> {
        self.db.commit_base(&self.pair_id, updates)
    }
}

pub fn new_pair_id() -> String {
    uuid::Uuid::new_v4().to_string()
}
