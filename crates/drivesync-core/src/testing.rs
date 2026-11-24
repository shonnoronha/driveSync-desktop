//! In-memory fakes of the three stores (feature `testing`). They behave like the phone engine's fakes:
//! "user" helpers change a side like another app would and never trigger hooks; store operations call the
//! `before_op` hook first. Return an error from the hook to inject a failure (or `StoreError::cancelled()` to
//! simulate a killed process), or change the store from it to simulate a concurrent edit.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Read, Write};
use std::sync::Mutex;

use md5::{Digest, Md5};

use crate::model::*;
use crate::plan::{RECYCLE_FOLDER, TEMP_SUFFIX, is_ignored};
use crate::store::*;

/// Lower-case hex MD5, the same format as Drive's `md5Checksum`.
pub fn md5_hex(bytes: &[u8]) -> String {
    let digest = Md5::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LocalOp {
    Scan,
    Stat,
    Md5,
    Read,
    WriteTemp,
    CommitTemp,
    DeleteTemp,
    CreateFolder,
    Move,
    Recycle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RemoteOp {
    Scan,
    Stat,
    Lookup,
    CreateFolder,
    Upload,
    Download,
    Move,
    Trash,
}

pub type Hook<O> = Box<dyn FnMut(O, Option<&RelPath>) -> StoreResult<()> + Send>;

fn call_hook<O: Copy>(
    slot: &Mutex<Option<Hook<O>>>,
    op: O,
    path: Option<&RelPath>,
) -> StoreResult<()> {
    let taken = slot.lock().unwrap().take();
    let Some(mut hook) = taken else { return Ok(()) };
    let result = hook(op, path);
    let mut guard = slot.lock().unwrap();
    if guard.is_none() {
        *guard = Some(hook);
    }
    result
}

fn not_found(what: impl std::fmt::Display) -> StoreError {
    StoreError::io(format!("no such local entry: {what}"))
}

// ---------------------------------------------------------------------------------------------------------------
// Local
// ---------------------------------------------------------------------------------------------------------------

#[derive(Clone)]
struct LocalNode {
    is_folder: bool,
    bytes: Vec<u8>,
    last_modified: i64,
    document_id: String,
}

struct LocalState {
    nodes: BTreeMap<RelPath, LocalNode>,
    now: i64,
    next_doc: u64,
    unavailable_reason: Option<String>,
}

/// In-memory local tree. Local mtimes come from their own clock, deliberately unrelated to Drive's (rule 3).
pub struct FakeLocalStore {
    state: Mutex<LocalState>,
    before_op: Mutex<Option<Hook<LocalOp>>>,
}

impl Default for FakeLocalStore {
    fn default() -> Self {
        Self::new(1_000_000)
    }
}

impl LocalState {
    fn tick(&mut self) -> i64 {
        self.now += 1;
        self.now
    }

    fn new_doc(&mut self) -> String {
        let id = format!("doc-{}", self.next_doc);
        self.next_doc += 1;
        id
    }

    fn mkdirs(&mut self, path: &RelPath) {
        if let Some(p) = path.parent() {
            self.mkdirs(&p);
        }
        if !self.nodes.contains_key(path) {
            let lm = self.tick();
            let doc = self.new_doc();
            self.nodes.insert(
                path.clone(),
                LocalNode {
                    is_folder: true,
                    bytes: vec![],
                    last_modified: lm,
                    document_id: doc,
                },
            );
        }
    }

    fn require_parent(&self, path: &RelPath) -> StoreResult<()> {
        match path.parent() {
            None => Ok(()),
            Some(p) if self.nodes.get(&p).is_some_and(|n| n.is_folder) => Ok(()),
            Some(p) => Err(StoreError::io(format!("parent folder missing: {p}"))),
        }
    }

    fn file_node(&self, path: &RelPath) -> StoreResult<&LocalNode> {
        let n = self.nodes.get(path).ok_or_else(|| not_found(path))?;
        if n.is_folder {
            return Err(StoreError::io(format!("{path} is a folder")));
        }
        Ok(n)
    }

    fn move_tree(&mut self, from: &RelPath, to: &RelPath) -> StoreResult<()> {
        let moving: Vec<(RelPath, LocalNode)> = self
            .nodes
            .iter()
            .filter(|(p, _)| *p == from || from.is_ancestor_of(p))
            .map(|(p, n)| (p.clone(), n.clone()))
            .collect();
        if moving.is_empty() {
            return Err(not_found(from));
        }
        if let Some(p) = to.parent() {
            self.mkdirs(&p);
        }
        for (p, _) in &moving {
            self.nodes.remove(p);
        }
        for (p, n) in moving {
            self.nodes.insert(p.rebase(from, to), n);
        }
        Ok(())
    }

    fn recycle_target(&self, path: &RelPath) -> RelPath {
        let mut candidate = RelPath::of(&format!("{RECYCLE_FOLDER}/{path}"));
        let mut n = 2;
        while self.nodes.contains_key(&candidate) {
            candidate = RelPath::of(&format!("{RECYCLE_FOLDER}/{path} ({n})"));
            n += 1;
        }
        candidate
    }

    fn entry(&self, path: &RelPath) -> Option<LocalEntry> {
        self.nodes.get(path).map(|n| LocalEntry {
            path: path.clone(),
            is_folder: n.is_folder,
            size: if n.is_folder { 0 } else { n.bytes.len() as i64 },
            last_modified: n.last_modified,
            md5: None,
            document_id: Some(n.document_id.clone()),
        })
    }
}

impl FakeLocalStore {
    pub fn new(start_time: i64) -> Self {
        FakeLocalStore {
            state: Mutex::new(LocalState {
                nodes: BTreeMap::new(),
                now: start_time,
                next_doc: 1,
                unavailable_reason: None,
            }),
            before_op: Mutex::new(None),
        }
    }

    pub fn set_hook(&self, hook: Option<Hook<LocalOp>>) {
        *self.before_op.lock().unwrap() = hook;
    }

    /// When set, `scan` returns `Unavailable` with this reason (drive unplugged, permission lost).
    pub fn set_unavailable(&self, reason: Option<&str>) {
        self.state.lock().unwrap().unavailable_reason = reason.map(str::to_string);
    }

    // ---- User-side helpers ----

    pub fn write(&self, path: &str, content: &str) {
        let p = RelPath::of(path);
        let mut s = self.state.lock().unwrap();
        if let Some(parent) = p.parent() {
            s.mkdirs(&parent);
        }
        let lm = s.tick();
        match s.nodes.get_mut(&p) {
            Some(n) if !n.is_folder => {
                n.bytes = content.as_bytes().to_vec();
                n.last_modified = lm;
            }
            _ => {
                let doc = s.new_doc();
                s.nodes.insert(
                    p,
                    LocalNode {
                        is_folder: false,
                        bytes: content.as_bytes().to_vec(),
                        last_modified: lm,
                        document_id: doc,
                    },
                );
            }
        }
    }

    /// Changes the mtime but not the content.
    pub fn touch(&self, path: &str) {
        let mut s = self.state.lock().unwrap();
        let lm = s.tick();
        s.nodes
            .get_mut(&RelPath::of(path))
            .expect("no such file")
            .last_modified = lm;
    }

    pub fn mkdir(&self, path: &str) {
        self.state.lock().unwrap().mkdirs(&RelPath::of(path));
    }

    pub fn delete(&self, path: &str) {
        let p = RelPath::of(path);
        self.state
            .lock()
            .unwrap()
            .nodes
            .retain(|k, _| !(*k == p || p.is_ancestor_of(k)));
    }

    pub fn rename(&self, from: &str, to: &str) {
        self.state
            .lock()
            .unwrap()
            .move_tree(&RelPath::of(from), &RelPath::of(to))
            .expect("rename");
    }

    pub fn content(&self, path: &str) -> Option<String> {
        let s = self.state.lock().unwrap();
        s.nodes
            .get(&RelPath::of(path))
            .filter(|n| !n.is_folder)
            .map(|n| String::from_utf8_lossy(&n.bytes).into_owned())
    }

    pub fn exists(&self, path: &str) -> bool {
        self.state
            .lock()
            .unwrap()
            .nodes
            .contains_key(&RelPath::of(path))
    }

    /// Synced files (path → content), without the recycle folder or temp files.
    pub fn files(&self) -> BTreeMap<String, String> {
        let s = self.state.lock().unwrap();
        s.nodes
            .iter()
            .filter(|(p, n)| !n.is_folder && !is_ignored(p))
            .map(|(p, n)| {
                (
                    p.to_string(),
                    String::from_utf8_lossy(&n.bytes).into_owned(),
                )
            })
            .collect()
    }

    pub fn folders(&self) -> HashSet<String> {
        let s = self.state.lock().unwrap();
        s.nodes
            .iter()
            .filter(|(p, n)| n.is_folder && !is_ignored(p))
            .map(|(p, _)| p.to_string())
            .collect()
    }

    /// Everything in the recycle folder (path → content), paths relative to the recycle folder.
    pub fn recycled(&self) -> BTreeMap<String, String> {
        let s = self.state.lock().unwrap();
        let prefix = format!("{RECYCLE_FOLDER}/");
        s.nodes
            .iter()
            .filter(|(p, n)| !n.is_folder && p.first_segment() == RECYCLE_FOLDER)
            .map(|(p, n)| {
                (
                    p.as_str().trim_start_matches(&prefix).to_string(),
                    String::from_utf8_lossy(&n.bytes).into_owned(),
                )
            })
            .collect()
    }

    pub fn temp_files(&self) -> HashSet<String> {
        let s = self.state.lock().unwrap();
        s.nodes
            .keys()
            .filter(|p| p.name().ends_with(TEMP_SUFFIX))
            .map(|p| p.to_string())
            .collect()
    }

    fn hook(&self, op: LocalOp, path: Option<&RelPath>) -> StoreResult<()> {
        call_hook(&self.before_op, op, path)
    }
}

impl LocalStore for FakeLocalStore {
    fn scan(&self) -> StoreResult<Snapshot<LocalEntry>> {
        self.hook(LocalOp::Scan, None)?;
        let s = self.state.lock().unwrap();
        if let Some(r) = &s.unavailable_reason {
            return Ok(Snapshot::Unavailable(r.clone()));
        }
        Ok(Snapshot::Available(
            s.nodes.keys().filter_map(|p| s.entry(p)).collect(),
        ))
    }

    fn stat(&self, path: &RelPath) -> StoreResult<Option<LocalEntry>> {
        self.hook(LocalOp::Stat, Some(path))?;
        Ok(self.state.lock().unwrap().entry(path))
    }

    fn md5(&self, path: &RelPath) -> StoreResult<String> {
        self.hook(LocalOp::Md5, Some(path))?;
        let s = self.state.lock().unwrap();
        Ok(md5_hex(&s.file_node(path)?.bytes))
    }

    fn open(&self, path: &RelPath) -> StoreResult<Box<dyn Read + Send>> {
        let bytes = self.state.lock().unwrap().file_node(path)?.bytes.clone();
        self.hook(LocalOp::Read, Some(path))?;
        Ok(Box::new(std::io::Cursor::new(bytes)))
    }

    fn write_temp(
        &self,
        temp: &RelPath,
        write: &mut dyn FnMut(&mut dyn Write) -> StoreResult<()>,
    ) -> StoreResult<LocalEntry> {
        self.hook(LocalOp::WriteTemp, Some(temp))?;
        {
            // Like a real file system, the temp file exists before any byte arrives.
            let mut s = self.state.lock().unwrap();
            s.require_parent(temp)?;
            let lm = s.tick();
            let doc = s.new_doc();
            s.nodes.insert(
                temp.clone(),
                LocalNode {
                    is_folder: false,
                    bytes: vec![],
                    last_modified: lm,
                    document_id: doc,
                },
            );
        }
        let mut out: Vec<u8> = Vec::new();
        let result = write(&mut out);
        let mut s = self.state.lock().unwrap();
        let lm = s.tick();
        if let Some(n) = s.nodes.get_mut(temp) {
            n.bytes = out;
            n.last_modified = lm;
        }
        result?;
        Ok(s.entry(temp).expect("temp file"))
    }

    fn commit_temp(
        &self,
        temp: &RelPath,
        target: &RelPath,
        recycle_existing: bool,
    ) -> StoreResult<LocalEntry> {
        self.hook(LocalOp::CommitTemp, Some(target))?;
        let mut s = self.state.lock().unwrap();
        let n = s.file_node(temp)?.clone();
        if s.nodes.contains_key(target) && recycle_existing {
            let dest = s.recycle_target(target);
            s.move_tree(target, &dest)?;
        }
        s.nodes.remove(temp);
        s.nodes.insert(target.clone(), n);
        Ok(s.entry(target).expect("committed"))
    }

    fn delete_temp(&self, temp: &RelPath) -> StoreResult<()> {
        self.hook(LocalOp::DeleteTemp, Some(temp))?;
        self.state.lock().unwrap().nodes.remove(temp);
        Ok(())
    }

    fn create_folder(&self, path: &RelPath) -> StoreResult<LocalEntry> {
        self.hook(LocalOp::CreateFolder, Some(path))?;
        let mut s = self.state.lock().unwrap();
        if let Some(n) = s.nodes.get(path) {
            if !n.is_folder {
                return Err(StoreError::io(format!("a file exists at {path}")));
            }
            return Ok(s.entry(path).expect("folder"));
        }
        s.require_parent(path)?;
        let lm = s.tick();
        let doc = s.new_doc();
        s.nodes.insert(
            path.clone(),
            LocalNode {
                is_folder: true,
                bytes: vec![],
                last_modified: lm,
                document_id: doc,
            },
        );
        Ok(s.entry(path).expect("folder"))
    }

    fn move_to(&self, from: &RelPath, to: &RelPath) -> StoreResult<LocalEntry> {
        self.hook(LocalOp::Move, Some(from))?;
        let mut s = self.state.lock().unwrap();
        if s.nodes.contains_key(to) {
            return Err(StoreError::io(format!("{to} already exists")));
        }
        s.require_parent(to)?;
        s.move_tree(from, to)?;
        Ok(s.entry(to).expect("moved"))
    }

    fn recycle(&self, path: &RelPath) -> StoreResult<()> {
        self.hook(LocalOp::Recycle, Some(path))?;
        let mut s = self.state.lock().unwrap();
        if !s.nodes.contains_key(path) {
            return Err(not_found(path));
        }
        let dest = s.recycle_target(path);
        s.move_tree(path, &dest)
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Remote
// ---------------------------------------------------------------------------------------------------------------

pub const GOOGLE_DOC_MIME_TYPE: &str = "application/vnd.google-apps.document";

#[derive(Clone)]
struct RemoteNode {
    file_id: String,
    path: RelPath,
    is_folder: bool,
    bytes: Vec<u8>,
    version: i64,
    modified_time: i64,
    mime_type: String,
    trashed: bool,
}

struct RemoteState {
    /// Insertion-ordered, like Drive's listing order in the fake.
    order: Vec<String>,
    nodes: HashMap<String, RemoteNode>,
    now: i64,
    next_id: u64,
    unavailable_reason: Option<String>,
}

pub type DownloadTransform = Box<dyn Fn(Vec<u8>) -> Vec<u8> + Send>;

/// In-memory Drive pair folder, keyed by file id like real Drive (several files may share one path). Drive's
/// clock starts far from the local clock on purpose (rule 3).
pub struct FakeRemoteStore {
    state: Mutex<RemoteState>,
    before_op: Mutex<Option<Hook<RemoteOp>>>,
    download_transform: Mutex<Option<DownloadTransform>>,
}

impl Default for FakeRemoteStore {
    fn default() -> Self {
        Self::new(9_000_000_000_000)
    }
}

impl RemoteState {
    fn tick(&mut self) -> i64 {
        self.now += 1;
        self.now
    }

    fn live(&self, path: &RelPath) -> Vec<String> {
        self.order
            .iter()
            .filter(|id| {
                let n = &self.nodes[*id];
                !n.trashed && n.path == *path
            })
            .cloned()
            .collect()
    }

    fn live_by_id(&self, id: &str) -> StoreResult<&RemoteNode> {
        self.nodes
            .get(id)
            .filter(|n| !n.trashed)
            .ok_or_else(|| StoreError::io(format!("no Drive file {id}")))
    }

    fn require_parent(&self, path: &RelPath) -> StoreResult<()> {
        let Some(parent) = path.parent() else {
            return Ok(());
        };
        if self.live(&parent).iter().any(|id| self.nodes[id].is_folder) {
            Ok(())
        } else {
            Err(StoreError::io(format!(
                "Drive parent folder missing: {parent}"
            )))
        }
    }

    fn create(&mut self, path: &RelPath, is_folder: bool, bytes: Vec<u8>, mime: &str) -> String {
        if let Some(p) = path.parent() {
            self.mkdirs(&p);
        }
        let id = format!("f{}", self.next_id);
        self.next_id += 1;
        let mt = self.tick();
        self.nodes.insert(
            id.clone(),
            RemoteNode {
                file_id: id.clone(),
                path: path.clone(),
                is_folder,
                bytes,
                version: 1,
                modified_time: mt,
                mime_type: mime.to_string(),
                trashed: false,
            },
        );
        self.order.push(id.clone());
        id
    }

    fn mkdirs(&mut self, path: &RelPath) -> String {
        if let Some(id) = self
            .live(path)
            .into_iter()
            .find(|id| self.nodes[id].is_folder)
        {
            return id;
        }
        self.create(path, true, vec![], FOLDER_MIME_TYPE)
    }

    fn descendants(&self, id: &str) -> Vec<String> {
        let n = &self.nodes[id];
        if !n.is_folder {
            return vec![];
        }
        let root = n.path.clone();
        self.order
            .iter()
            .filter(|other| {
                let o = &self.nodes[*other];
                !o.trashed && root.is_ancestor_of(&o.path)
            })
            .cloned()
            .collect()
    }

    fn move_tree(&mut self, id: &str, to: &RelPath) {
        let from = self.nodes[id].path.clone();
        for d in self.descendants(id) {
            let node = self.nodes.get_mut(&d).expect("descendant");
            node.path = node.path.rebase(&from, to);
        }
        let mt = self.tick();
        let n = self.nodes.get_mut(id).expect("node");
        n.path = to.clone();
        n.modified_time = mt;
        n.version += 1; // Drive bumps the version on any metadata change, renames included.
    }

    fn trash_tree(&mut self, id: &str) {
        for d in self.descendants(id) {
            self.nodes.get_mut(&d).expect("descendant").trashed = true;
        }
        self.nodes.get_mut(id).expect("node").trashed = true;
    }

    fn entry(&self, id: &str) -> RemoteEntry {
        let n = &self.nodes[id];
        let native = n.mime_type.starts_with(GOOGLE_APPS_MIME_PREFIX);
        RemoteEntry {
            path: n.path.clone(),
            file_id: n.file_id.clone(),
            is_folder: n.is_folder,
            size: if n.is_folder || native {
                0
            } else {
                n.bytes.len() as i64
            },
            md5: if n.is_folder || native {
                None
            } else {
                Some(md5_hex(&n.bytes))
            },
            version: n.version,
            modified_time: n.modified_time,
            mime_type: n.mime_type.clone(),
        }
    }
}

impl FakeRemoteStore {
    pub fn new(start_time: i64) -> Self {
        FakeRemoteStore {
            state: Mutex::new(RemoteState {
                order: vec![],
                nodes: HashMap::new(),
                now: start_time,
                next_id: 1,
                unavailable_reason: None,
            }),
            before_op: Mutex::new(None),
            download_transform: Mutex::new(None),
        }
    }

    pub fn set_hook(&self, hook: Option<Hook<RemoteOp>>) {
        *self.before_op.lock().unwrap() = hook;
    }

    /// When set, `scan` returns `Unavailable` (pair folder trashed, access revoked).
    pub fn set_unavailable(&self, reason: Option<&str>) {
        self.state.lock().unwrap().unavailable_reason = reason.map(str::to_string);
    }

    /// Applied to the bytes `download` sends, e.g. to simulate a truncated or corrupted transfer.
    pub fn set_download_transform(&self, transform: Option<DownloadTransform>) {
        *self.download_transform.lock().unwrap() = transform;
    }

    // ---- User-side helpers ----

    /// Edits the single live file at `path`, or creates it (and missing parent folders). Returns its id.
    pub fn write(&self, path: &str, content: &str) -> String {
        let p = RelPath::of(path);
        let mut s = self.state.lock().unwrap();
        let existing: Vec<String> = s
            .live(&p)
            .into_iter()
            .filter(|id| !s.nodes[id].is_folder)
            .collect();
        assert!(
            existing.len() <= 1,
            "several Drive files at {path}; use write_duplicate"
        );
        if let Some(id) = existing.into_iter().next() {
            let mt = s.tick();
            let n = s.nodes.get_mut(&id).expect("node");
            n.bytes = content.as_bytes().to_vec();
            n.version += 1;
            n.modified_time = mt;
            id
        } else {
            s.create(&p, false, content.as_bytes().to_vec(), DEFAULT_MIME_TYPE)
        }
    }

    /// Always creates a new file, even if one with this name exists (Drive allows that).
    pub fn write_duplicate(&self, path: &str, content: &str) -> String {
        self.state.lock().unwrap().create(
            &RelPath::of(path),
            false,
            content.as_bytes().to_vec(),
            DEFAULT_MIME_TYPE,
        )
    }

    pub fn google_doc(&self, path: &str) -> String {
        self.state
            .lock()
            .unwrap()
            .create(&RelPath::of(path), false, vec![], GOOGLE_DOC_MIME_TYPE)
    }

    pub fn mkdir(&self, path: &str) -> String {
        self.state.lock().unwrap().mkdirs(&RelPath::of(path))
    }

    pub fn trash_at(&self, path: &str) {
        let mut s = self.state.lock().unwrap();
        for id in s.live(&RelPath::of(path)) {
            s.trash_tree(&id);
        }
    }

    pub fn rename(&self, from: &str, to: &str) {
        let mut s = self.state.lock().unwrap();
        let ids = s.live(&RelPath::of(from));
        assert_eq!(ids.len(), 1, "expected one Drive entry at {from}");
        s.move_tree(&ids[0], &RelPath::of(to));
    }

    pub fn content(&self, path: &str) -> Option<String> {
        let s = self.state.lock().unwrap();
        let files: Vec<String> = s
            .live(&RelPath::of(path))
            .into_iter()
            .filter(|id| !s.nodes[id].is_folder)
            .collect();
        if files.len() != 1 {
            return None;
        }
        Some(String::from_utf8_lossy(&s.nodes[&files[0]].bytes).into_owned())
    }

    pub fn file_id(&self, path: &str) -> String {
        let s = self.state.lock().unwrap();
        let ids = s.live(&RelPath::of(path));
        assert_eq!(ids.len(), 1, "expected one Drive entry at {path}");
        ids[0].clone()
    }

    /// Live (non-trashed) byte files: path → contents (a list, because Drive allows duplicates).
    pub fn files(&self) -> BTreeMap<String, Vec<String>> {
        let s = self.state.lock().unwrap();
        let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for id in &s.order {
            let n = &s.nodes[id];
            if !n.trashed && !n.is_folder && !n.mime_type.starts_with(GOOGLE_APPS_MIME_PREFIX) {
                out.entry(n.path.to_string())
                    .or_default()
                    .push(String::from_utf8_lossy(&n.bytes).into_owned());
            }
        }
        out
    }

    pub fn folders(&self) -> HashSet<String> {
        let s = self.state.lock().unwrap();
        s.nodes
            .values()
            .filter(|n| !n.trashed && n.is_folder)
            .map(|n| n.path.to_string())
            .collect()
    }

    /// Paths of trashed entries (files and folders).
    pub fn trashed(&self) -> Vec<String> {
        let s = self.state.lock().unwrap();
        s.order
            .iter()
            .map(|id| &s.nodes[id])
            .filter(|n| n.trashed)
            .map(|n| n.path.to_string())
            .collect()
    }

    fn hook(&self, op: RemoteOp, path: Option<&RelPath>) -> StoreResult<()> {
        call_hook(&self.before_op, op, path)
    }

    fn path_of(&self, id: &str) -> Option<RelPath> {
        self.state
            .lock()
            .unwrap()
            .nodes
            .get(id)
            .map(|n| n.path.clone())
    }
}

impl RemoteStore for FakeRemoteStore {
    fn access_mode(&self) -> AccessMode {
        AccessMode::AppFolder
    }

    fn scan(&self) -> StoreResult<Snapshot<RemoteEntry>> {
        self.hook(RemoteOp::Scan, None)?;
        let s = self.state.lock().unwrap();
        if let Some(r) = &s.unavailable_reason {
            return Ok(Snapshot::Unavailable(r.clone()));
        }
        Ok(Snapshot::Available(
            s.order
                .iter()
                .filter(|id| !s.nodes[*id].trashed)
                .map(|id| s.entry(id))
                .collect(),
        ))
    }

    fn stat(&self, file_id: &str) -> StoreResult<Option<RemoteEntry>> {
        let path = self.path_of(file_id);
        self.hook(RemoteOp::Stat, path.as_ref())?;
        let s = self.state.lock().unwrap();
        Ok(s.nodes
            .get(file_id)
            .filter(|n| !n.trashed)
            .map(|_| s.entry(file_id)))
    }

    fn lookup(&self, path: &RelPath) -> StoreResult<Vec<RemoteEntry>> {
        self.hook(RemoteOp::Lookup, Some(path))?;
        let s = self.state.lock().unwrap();
        Ok(s.live(path).iter().map(|id| s.entry(id)).collect())
    }

    fn create_folder(&self, path: &RelPath) -> StoreResult<RemoteEntry> {
        self.hook(RemoteOp::CreateFolder, Some(path))?;
        let mut s = self.state.lock().unwrap();
        s.require_parent(path)?;
        let id = s.create(path, true, vec![], FOLDER_MIME_TYPE);
        Ok(s.entry(&id))
    }

    fn upload(
        &self,
        path: &RelPath,
        replaces_file_id: Option<&str>,
        modified_time: i64,
        content: &mut dyn Read,
        verify_before_commit: &mut dyn FnMut() -> StoreResult<bool>,
    ) -> StoreResult<Option<RemoteEntry>> {
        self.hook(RemoteOp::Upload, Some(path))?;
        self.state.lock().unwrap().require_parent(path)?;
        let mut bytes = Vec::new();
        content.read_to_end(&mut bytes)?;
        if !verify_before_commit()? {
            return Ok(None);
        }
        let mut s = self.state.lock().unwrap();
        let id = match replaces_file_id {
            Some(id) => {
                s.live_by_id(id)?;
                let n = s.nodes.get_mut(id).expect("node");
                n.bytes = bytes;
                n.version += 1;
                id.to_string()
            }
            None => s.create(path, false, bytes, DEFAULT_MIME_TYPE),
        };
        s.nodes.get_mut(&id).expect("node").modified_time = modified_time;
        Ok(Some(s.entry(&id)))
    }

    fn download(&self, file_id: &str, sink: &mut dyn Write) -> StoreResult<()> {
        let (bytes, path) = {
            let s = self.state.lock().unwrap();
            let n = s.live_by_id(file_id)?;
            (n.bytes.clone(), n.path.clone())
        };
        self.hook(RemoteOp::Download, Some(&path))?;
        let bytes = match &*self.download_transform.lock().unwrap() {
            Some(t) => t(bytes),
            None => bytes,
        };
        sink.write_all(&bytes)?;
        Ok(())
    }

    fn move_to(&self, file_id: &str, to: &RelPath) -> StoreResult<RemoteEntry> {
        let path = self.state.lock().unwrap().live_by_id(file_id)?.path.clone();
        self.hook(RemoteOp::Move, Some(&path))?;
        let mut s = self.state.lock().unwrap();
        s.require_parent(to)?;
        s.move_tree(file_id, to);
        Ok(s.entry(file_id))
    }

    fn trash(&self, file_id: &str) -> StoreResult<()> {
        let path = self.state.lock().unwrap().live_by_id(file_id)?.path.clone();
        self.hook(RemoteOp::Trash, Some(&path))?;
        self.state.lock().unwrap().trash_tree(file_id);
        Ok(())
    }
}

// ---------------------------------------------------------------------------------------------------------------
// Base
// ---------------------------------------------------------------------------------------------------------------

pub type CommitHook = Box<dyn FnMut(&[BaseUpdate]) -> StoreResult<()> + Send>;

/// Base store kept in memory. `commits()` counts calls so tests can check per-action checkpointing.
#[derive(Default)]
pub struct InMemoryBaseStore {
    entries: Mutex<Option<BTreeMap<RelPath, BaseEntry>>>,
    commits: Mutex<usize>,
    before_commit: Mutex<Option<CommitHook>>,
}

impl InMemoryBaseStore {
    pub fn commits(&self) -> usize {
        *self.commits.lock().unwrap()
    }

    /// Return an error from this to simulate a failed database write.
    pub fn set_before_commit(&self, hook: Option<CommitHook>) {
        *self.before_commit.lock().unwrap() = hook;
    }

    /// Simulates cleared app data / reinstall: no base at all.
    pub fn clear(&self) {
        *self.entries.lock().unwrap() = None;
    }

    pub fn entry(&self, path: &str) -> Option<BaseEntry> {
        self.entries
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|m| m.get(&RelPath::of(path)).cloned())
    }

    pub fn paths(&self) -> HashSet<String> {
        self.entries
            .lock()
            .unwrap()
            .as_ref()
            .map(|m| m.keys().map(|p| p.to_string()).collect())
            .unwrap_or_default()
    }
}

impl BaseStore for InMemoryBaseStore {
    fn load(&self) -> StoreResult<Option<BaseSnapshot>> {
        Ok(self.entries.lock().unwrap().as_ref().map(|m| BaseSnapshot {
            entries: m.values().cloned().collect(),
        }))
    }

    fn commit(&self, updates: &[BaseUpdate]) -> StoreResult<()> {
        if let Some(hook) = self.before_commit.lock().unwrap().as_mut() {
            hook(updates)?;
        }
        let mut guard = self.entries.lock().unwrap();
        let map = guard.get_or_insert_with(BTreeMap::new);
        for u in updates {
            match u {
                BaseUpdate::Put(e) => {
                    map.insert(e.path.clone(), e.clone());
                }
                BaseUpdate::Remove(p) => {
                    map.remove(p);
                }
            }
        }
        *self.commits.lock().unwrap() += 1;
        Ok(())
    }
}
