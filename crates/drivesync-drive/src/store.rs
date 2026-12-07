//! The Drive side of one pair and the "Drive Sync" folders. Ports of the phone's `DriveRemoteStore`,
//! `DriveNames` and `DriveSyncFolders`.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::sync::Arc;

use drivesync_core::{
    AccessMode, RelPath, RemoteEntry, RemoteStore, Snapshot, StoreError, StoreResult,
};

use crate::client::{DriveClient, DriveFile, UploadExtras, epoch_millis, query};

/// Maps a Drive name to one path segment. Drive allows `/` in names and names like `.` or `..`, which cannot be
/// path segments. Same interim mapping as the phone until the name-mapping layer lands.
pub mod names {
    pub const REPLACEMENT: char = '_';

    pub fn to_segment(name: &str) -> String {
        let cleaned = name.replace('/', "_");
        match cleaned.as_str() {
            "" => "_".into(),
            "." | ".." => format!("_{cleaned}"),
            _ => cleaned,
        }
    }

    /// True when a Drive name other than `segment` itself could map to `segment`.
    pub fn may_be_mapped(segment: &str) -> bool {
        segment.contains(REPLACEMENT)
    }
}

pub fn to_entry(file: &DriveFile, path: RelPath) -> RemoteEntry {
    RemoteEntry {
        path,
        file_id: file.id.clone(),
        is_folder: file.is_folder(),
        size: file
            .size
            .as_deref()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0),
        md5: file.md5_checksum.clone(),
        version: file
            .version
            .as_deref()
            .and_then(|s| s.parse().ok())
            .unwrap_or(0),
        modified_time: epoch_millis(file.modified_time.as_deref()),
        mime_type: file.mime_type.clone(),
    }
}

/// Private folders: turns file contents into what Drive stores and back, and reads each stored file's real
/// checksum and size from its properties. The sync engine above only ever sees the real contents, so all of its
/// rules apply unchanged.
pub trait ContentCodec: Send + Sync {
    /// The real (MD5 hex, size) of a stored file, from its properties; `None` when it isn't in the stored form.
    /// Such a file is shown to the engine as a Google-native file, so it is skipped: never downloaded, never
    /// deleted.
    fn real_content(&self, app_properties: &BTreeMap<String, String>) -> Option<(String, i64)>;
    /// Writes the stored form of `content` to `out` and returns the properties to store with it.
    fn encode(
        &self,
        content: &mut dyn Read,
        out: &mut dyn Write,
    ) -> StoreResult<BTreeMap<String, String>>;
    /// Writes the real content of a stored file to `out`.
    fn decode(&self, stored: &mut dyn Read, out: &mut dyn Write) -> StoreResult<()>;
    /// The MIME type stored files get.
    fn mime_type(&self) -> &str;
}

/// What a file that isn't in the stored form looks like to the engine (a Google-native type: skipped).
pub const NOT_ENCODED_MIME_TYPE: &str = "application/vnd.google-apps.drivesync-not-encrypted";

fn temp_err(e: std::io::Error) -> StoreError {
    StoreError::io(format!("can't use a temporary file: {e}"))
}

/// Keeps `q` well under Drive's query length limit.
const PARENTS_PER_QUERY: usize = 40;
const MAX_DEPTH: usize = 256;

/// `RemoteStore` for one pair, rooted at the pair's Drive folder id. Paths are rebuilt from parent ids on every
/// call instead of being cached, so the re-checks before writes (rule 4) see Drive as it is now. Where Drive
/// holds several folders with one name, the one with the lowest id is used to place new items.
pub struct DriveRemoteStore {
    client: Arc<DriveClient>,
    pair_folder_id: String,
    access_mode: AccessMode,
    codec: Option<Arc<dyn ContentCodec>>,
}

impl DriveRemoteStore {
    pub fn new(client: Arc<DriveClient>, pair_folder_id: impl Into<String>) -> Self {
        DriveRemoteStore {
            client,
            pair_folder_id: pair_folder_id.into(),
            access_mode: AccessMode::AppFolder,
            codec: None,
        }
    }

    /// A private folder: contents go through `codec` both ways.
    pub fn with_codec(mut self, codec: Arc<dyn ContentCodec>) -> Self {
        self.codec = Some(codec);
        self
    }

    /// The engine's view of a Drive file: with a codec, its real checksum and size (or "not encoded").
    fn entry(&self, file: &DriveFile, path: RelPath) -> RemoteEntry {
        let mut entry = to_entry(file, path);
        if let Some(codec) = &self.codec
            && !entry.is_folder
            && !entry.is_google_native()
        {
            match codec.real_content(&file.app_properties) {
                Some((md5, size)) => {
                    entry.md5 = Some(md5);
                    entry.size = size;
                }
                None => {
                    entry.md5 = None;
                    entry.mime_type = NOT_ENCODED_MIME_TYPE.into();
                }
            }
        }
        entry
    }

    pub fn with_access_mode(mut self, mode: AccessMode) -> Self {
        self.access_mode = mode;
        self
    }

    fn scan_batch(
        &self,
        batch: &[String],
        folder_paths: &HashMap<String, Option<RelPath>>,
    ) -> StoreResult<Vec<(DriveFile, RelPath)>> {
        let files = self.client.list_all(&query::children_of(batch))?;
        Ok(files
            .into_iter()
            .filter_map(|file| {
                let parent = file.parents.iter().find(|p| batch.contains(p))?.clone();
                let path = child_path(folder_paths.get(&parent).cloned().flatten(), &file.name);
                Some((file, path))
            })
            .collect())
    }

    /// The path of `file` inside this pair, or `None` when it is not (or no longer) inside the pair folder.
    fn path_of(&self, file: &DriveFile) -> StoreResult<Option<RelPath>> {
        let mut segments = vec![names::to_segment(&file.name)];
        let mut parent_id = file.parents.first().cloned();
        for _ in 0..MAX_DEPTH {
            let Some(pid) = parent_id else {
                return Ok(None);
            };
            if pid == self.pair_folder_id {
                segments.reverse();
                return Ok(RelPath::parse(&segments.join("/")).ok());
            }
            let Some(parent) = self.client.get_or_none(&pid)?.filter(|p| !p.trashed) else {
                return Ok(None);
            };
            segments.push(names::to_segment(&parent.name));
            parent_id = parent.parents.first().cloned();
        }
        Ok(None)
    }

    /// All live folders at `path` (the pair folder itself for `None`), following every same-name duplicate.
    fn folders_at(&self, path: Option<&RelPath>) -> StoreResult<Vec<DriveFile>> {
        let Some(root) = self.client.get_or_none(&self.pair_folder_id)? else {
            return Ok(vec![]);
        };
        let mut folders = vec![root];
        if let Some(path) = path {
            for segment in path.segments() {
                let ids: Vec<String> = folders.iter().map(|f| f.id.clone()).collect();
                folders = self
                    .children_named(&ids, segment)?
                    .into_iter()
                    .filter(|f| f.is_folder())
                    .collect();
                if folders.is_empty() {
                    return Ok(vec![]);
                }
            }
        }
        Ok(folders)
    }

    fn folder_id_for(&self, path: Option<&RelPath>) -> StoreResult<String> {
        match path {
            None => Ok(self.pair_folder_id.clone()),
            Some(p) => self
                .folders_at(Some(p))?
                .into_iter()
                .map(|f| f.id)
                .min()
                .ok_or_else(|| StoreError::io(format!("Drive folder {p} does not exist"))),
        }
    }

    fn children_named(&self, parent_ids: &[String], segment: &str) -> StoreResult<Vec<DriveFile>> {
        let mut found = self
            .client
            .list_all(&query::child_named(parent_ids, segment))?;
        if names::may_be_mapped(segment) {
            let mut seen: HashSet<String> = found.iter().map(|f| f.id.clone()).collect();
            for f in self.client.list_all(&query::children_of(parent_ids))? {
                if names::to_segment(&f.name) == segment && seen.insert(f.id.clone()) {
                    found.push(f);
                }
            }
        }
        Ok(found)
    }
}

fn child_path(parent: Option<RelPath>, name: &str) -> RelPath {
    let segment = names::to_segment(name);
    match parent {
        Some(p) => p.child(&segment),
        None => RelPath::of(&segment),
    }
}

impl RemoteStore for DriveRemoteStore {
    fn access_mode(&self) -> AccessMode {
        self.access_mode
    }

    fn scan(&self) -> StoreResult<Snapshot<RemoteEntry>> {
        match self.client.get_or_none(&self.pair_folder_id)? {
            None => {
                return Ok(Snapshot::Unavailable(
                    "The folder's Drive folder no longer exists".into(),
                ));
            }
            Some(f) if f.trashed => {
                return Ok(Snapshot::Unavailable(
                    "The folder's Drive folder is in the trash".into(),
                ));
            }
            Some(f) if !f.is_folder() => {
                return Ok(Snapshot::Unavailable(
                    "The folder's Drive item is not a folder".into(),
                ));
            }
            Some(_) => {}
        }
        let mut entries = Vec::new();
        let mut visited: HashSet<String> = HashSet::from([self.pair_folder_id.clone()]);
        // Breadth-first, one query per batch of folders of the same depth.
        let mut level: HashMap<String, Option<RelPath>> =
            HashMap::from([(self.pair_folder_id.clone(), None)]);
        while !level.is_empty() {
            let mut ids: Vec<String> = level.keys().cloned().collect();
            ids.sort();
            let mut next = HashMap::new();
            for batch in ids.chunks(PARENTS_PER_QUERY) {
                for (file, path) in self.scan_batch(batch, &level)? {
                    if file.is_folder() && visited.insert(file.id.clone()) {
                        next.insert(file.id.clone(), Some(path.clone()));
                    }
                    entries.push(self.entry(&file, path));
                }
            }
            level = next;
        }
        Ok(Snapshot::Available(entries))
    }

    fn stat(&self, file_id: &str) -> StoreResult<Option<RemoteEntry>> {
        let Some(file) = self.client.get_or_none(file_id)?.filter(|f| !f.trashed) else {
            return Ok(None);
        };
        Ok(self.path_of(&file)?.map(|p| self.entry(&file, p)))
    }

    fn lookup(&self, path: &RelPath) -> StoreResult<Vec<RemoteEntry>> {
        let parents = self.folders_at(path.parent().as_ref())?;
        if parents.is_empty() {
            return Ok(vec![]);
        }
        let ids: Vec<String> = parents.into_iter().map(|f| f.id).collect();
        Ok(self
            .children_named(&ids, path.name())?
            .iter()
            .map(|f| self.entry(f, path.clone()))
            .collect())
    }

    fn create_folder(&self, path: &RelPath) -> StoreResult<RemoteEntry> {
        let parent = self.folder_id_for(path.parent().as_ref())?;
        Ok(to_entry(
            &self.client.create_folder(path.name(), &parent, None)?,
            path.clone(),
        ))
    }

    fn upload(
        &self,
        path: &RelPath,
        replaces_file_id: Option<&str>,
        modified_time: i64,
        content: &mut dyn Read,
        verify: &mut dyn FnMut() -> StoreResult<bool>,
    ) -> StoreResult<Option<RemoteEntry>> {
        // A private folder uploads the encoded form, written to a temporary file first so a resumed upload sends
        // the same bytes. Reading the whole file before uploading only makes rule 5's check stricter.
        let mut encoded;
        let (content, extras): (&mut dyn Read, UploadExtras) = match &self.codec {
            None => (content, UploadExtras::default()),
            Some(codec) => {
                encoded = tempfile::tempfile().map_err(temp_err)?;
                let app_properties = {
                    let mut out = BufWriter::new(&mut encoded);
                    let props = codec.encode(content, &mut out)?;
                    out.flush().map_err(temp_err)?;
                    props
                };
                encoded.seek(SeekFrom::Start(0)).map_err(temp_err)?;
                let extras = UploadExtras {
                    mime_type: Some(codec.mime_type().to_string()),
                    app_properties,
                };
                (&mut encoded, extras)
            }
        };
        let uploaded = match replaces_file_id {
            Some(id) => {
                self.client
                    .upload_replace_with(id, modified_time, content, verify, &extras)?
            }
            None => {
                let parent = self.folder_id_for(path.parent().as_ref())?;
                self.client.upload_new_with(
                    &parent,
                    path.name(),
                    modified_time,
                    content,
                    verify,
                    &extras,
                )?
            }
        };
        Ok(uploaded.map(|f| self.entry(&f, path.clone())))
    }

    fn download(&self, file_id: &str, sink: &mut dyn Write) -> StoreResult<()> {
        let Some(codec) = &self.codec else {
            return self.client.download(file_id, sink);
        };
        // The stored form goes to a temporary file, then its real content to `sink` (the engine's hidden temp
        // file, verified against the real checksum before it replaces anything).
        let mut stored = tempfile::tempfile().map_err(temp_err)?;
        {
            let mut out = BufWriter::new(&mut stored);
            self.client.download(file_id, &mut out)?;
            out.flush().map_err(temp_err)?;
        }
        stored.seek(SeekFrom::Start(0)).map_err(temp_err)?;
        codec.decode(&mut std::io::BufReader::new(stored), sink)
    }

    fn move_to(&self, file_id: &str, to: &RelPath) -> StoreResult<RemoteEntry> {
        let current = self
            .client
            .get_or_none(file_id)?
            .ok_or_else(|| StoreError::io(format!("Drive file {file_id} no longer exists")))?;
        let parent = self.folder_id_for(to.parent().as_ref())?;
        Ok(self.entry(
            &self
                .client
                .move_file(file_id, to.name(), &parent, &current.parents)?,
            to.clone(),
        ))
    }

    fn trash(&self, file_id: &str) -> StoreResult<()> {
        self.client.trash(file_id).map(|_| ())
    }
}

// ---------------------------------------------------------------------------------------------------------------
// The "Drive Sync" root and its per-pair folders
// ---------------------------------------------------------------------------------------------------------------

pub const ROOT_NAME: &str = "Drive Sync";
pub const KEY_ROLE: &str = "role";
pub const KEY_PAIR_ID: &str = "pairId";
pub const ROLE_ROOT: &str = "root";
pub const ROLE_PAIR: &str = "pair";
/// A private (end-to-end encrypted) pair folder. Versions without private folders look for `pair` only.
pub const ROLE_PRIVATE_PAIR: &str = "privatePair";
/// On a private pair folder: the vault id of the key that opens it.
pub const KEY_VAULT_ID: &str = "vaultId";
const MY_DRIVE: &str = "root";
const DEFAULT_PAIR_NAME: &str = "Folder";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderStatus {
    Ok,
    Trashed,
    Missing,
}

/// A pair folder inside the root. `pair_id` is `None` for a folder whose tag was lost; it can still be linked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairFolder {
    pub folder_id: String,
    pub name: String,
    pub pair_id: Option<String>,
    /// Set for a private folder: the id of the key that opens it.
    pub vault_id: Option<String>,
}

/// The root and pair folders are found by private `appProperties` tags and tracked by id, so the user may rename
/// or move them, and a reinstall or another device reuses the existing root instead of creating another one.
/// The tags are the phone's, so both apps find the same folders.
pub struct DriveSyncFolders {
    client: Arc<DriveClient>,
}

impl DriveSyncFolders {
    pub fn new(client: Arc<DriveClient>) -> Self {
        DriveSyncFolders { client }
    }

    /// The existing tagged root, or a new one in My Drive. Call on first sign-in only: once the app knows the
    /// root id it must use [`Self::status`] and never silently re-create a trashed root. If two devices raced and
    /// created two roots, every device picks the same one: the oldest.
    pub fn find_or_create_root(&self) -> StoreResult<String> {
        match self.find_root()? {
            Some(root) => Ok(root.id),
            None => Ok(self.create_root()?.id),
        }
    }

    pub fn find_root(&self) -> StoreResult<Option<DriveFile>> {
        let mut roots = self
            .client
            .list_all(&query::folders_tagged(KEY_ROLE, ROLE_ROOT))?;
        roots.sort_by(|a, b| {
            epoch_millis(a.created_time.as_deref())
                .cmp(&epoch_millis(b.created_time.as_deref()))
                .then_with(|| a.id.cmp(&b.id))
        });
        Ok(roots.into_iter().next())
    }

    pub fn create_root(&self) -> StoreResult<DriveFile> {
        self.client.create_folder(
            ROOT_NAME,
            MY_DRIVE,
            Some(BTreeMap::from([(KEY_ROLE.into(), ROLE_ROOT.into())])),
        )
    }

    /// Whether a tracked root or pair folder still exists (recovery asks the user, never auto-fixes).
    pub fn status(&self, folder_id: &str) -> StoreResult<FolderStatus> {
        Ok(match self.client.get_or_none(folder_id)? {
            None => FolderStatus::Missing,
            Some(f) if !f.is_folder() => FolderStatus::Missing,
            Some(f) if f.trashed => FolderStatus::Trashed,
            Some(_) => FolderStatus::Ok,
        })
    }

    /// "Remove folder and trash its Drive folder": Drive trash, never a permanent delete.
    pub fn trash_folder(&self, folder_id: &str) -> StoreResult<()> {
        self.client.trash(folder_id).map(|_| ())
    }

    /// Tagged pair folders inside the root, for "link to an existing Drive Sync folder".
    pub fn pair_folders(&self, root_id: &str) -> StoreResult<Vec<PairFolder>> {
        let mut out: Vec<PairFolder> = self
            .client
            .list_all(&query::children_of(&[root_id.to_string()]))?
            .into_iter()
            .filter(|f| {
                f.is_folder()
                    && matches!(
                        f.app_properties.get(KEY_ROLE).map(String::as_str),
                        Some(ROLE_PAIR | ROLE_PRIVATE_PAIR)
                    )
            })
            .map(|f| {
                let private =
                    f.app_properties.get(KEY_ROLE).map(String::as_str) == Some(ROLE_PRIVATE_PAIR);
                PairFolder {
                    folder_id: f.id.clone(),
                    name: f.name.clone(),
                    pair_id: f.app_properties.get(KEY_PAIR_ID).cloned(),
                    // A private folder without a vault id can't be opened by any key: still private.
                    vault_id: private.then(|| {
                        f.app_properties
                            .get(KEY_VAULT_ID)
                            .cloned()
                            .unwrap_or_default()
                    }),
                }
            })
            .collect();
        out.sort_by(|a, b| drivesync_core::utf16_cmp(&a.name, &b.name));
        Ok(out)
    }

    /// Creates the folder for a new pair, named after the local folder. Drive allows duplicate names, but the app
    /// appends " (2)", " (3)", ... so the user can tell them apart. With `vault_id`, a private folder.
    pub fn create_pair_folder(
        &self,
        root_id: &str,
        local_folder_name: &str,
        pair_id: &str,
        vault_id: Option<&str>,
    ) -> StoreResult<PairFolder> {
        let taken: HashSet<String> = self
            .client
            .list_all(&query::children_of(&[root_id.to_string()]))?
            .into_iter()
            .map(|f| f.name)
            .collect();
        let wanted = if local_folder_name.trim().is_empty() {
            DEFAULT_PAIR_NAME
        } else {
            local_folder_name
        };
        let name = unique_name(wanted, &taken);
        let mut props = BTreeMap::from([
            (KEY_ROLE.to_string(), ROLE_PAIR.to_string()),
            (KEY_PAIR_ID.to_string(), pair_id.to_string()),
        ]);
        if let Some(vault_id) = vault_id {
            props.insert(KEY_ROLE.to_string(), ROLE_PRIVATE_PAIR.to_string());
            props.insert(KEY_VAULT_ID.to_string(), vault_id.to_string());
        }
        let folder = self.client.create_folder(&name, root_id, Some(props))?;
        Ok(PairFolder {
            folder_id: folder.id,
            name: folder.name,
            pair_id: Some(pair_id.into()),
            vault_id: vault_id.map(String::from),
        })
    }
}

pub fn unique_name(wanted: &str, taken: &HashSet<String>) -> String {
    (1..)
        .map(|n| {
            if n == 1 {
                wanted.to_string()
            } else {
                format!("{wanted} ({n})")
            }
        })
        .find(|n| !taken.contains(n))
        .expect("infinite sequence")
}
