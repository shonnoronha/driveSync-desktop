//! An in-memory Drive speaking the HTTP subset this client uses (feature `testing`): files.list with the queries
//! from [`crate::client::query`], get, create, update (rename, re-parent, trash), media download and resumable
//! uploads. Failures can be injected per request. It plays the role of the phone's `FakeDriveServer`.

use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::sync::Mutex;

use drivesync_core::{DEFAULT_MIME_TYPE, FOLDER_MIME_TYPE};
use md5::{Digest, Md5};

use crate::client::{DriveFile, DriveFileList, DriveFileMetadata, rfc3339};
use crate::http::{Method, Reply, Request, Transport, TransportError};

pub const FAKE_BASE_URL: &str = "https://drive.fake";

#[derive(Clone)]
struct Node {
    file: DriveFile,
    bytes: Vec<u8>,
}

struct Session {
    /// `None` creates a new file with `metadata`; `Some(id)` replaces that file's content.
    target: Option<String>,
    metadata: DriveFileMetadata,
    received: Vec<u8>,
}

/// What a request matcher can make the next matching request do.
#[derive(Clone)]
pub enum Fault {
    /// Answer with this status and JSON error reason.
    Status(u16, Option<&'static str>),
    /// No answer at all.
    Transport,
}

struct Injected {
    method: Method,
    url_contains: String,
    fault: Fault,
    remaining: usize,
}

struct State {
    nodes: HashMap<String, Node>,
    order: Vec<String>,
    next_id: u64,
    clock: i64,
    sessions: HashMap<String, Session>,
    next_session: u64,
    faults: Vec<Injected>,
    page_size: usize,
    requests: Vec<(Method, String)>,
    /// The account's storage limit (`None`: unlimited) and what other Google apps use of it.
    quota_limit: Option<u64>,
    other_usage: u64,
}

pub struct FakeDrive {
    state: Mutex<State>,
}

impl Default for FakeDrive {
    fn default() -> Self {
        Self::new()
    }
}

fn md5_hex(bytes: &[u8]) -> String {
    Md5::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn reply_json<T: serde::Serialize>(status: u16, value: &T) -> Reply {
    Reply {
        status,
        headers: vec![("Content-Type".into(), "application/json".into())],
        body: serde_json::to_vec(value).unwrap(),
    }
}

fn error(status: u16, reason: &str, message: &str) -> Reply {
    reply_json(
        status,
        &serde_json::json!({"error": {"code": status, "message": message, "errors": [{"reason": reason}]}}),
    )
}

impl FakeDrive {
    pub fn new() -> Self {
        let mut nodes = HashMap::new();
        // "root" is My Drive.
        nodes.insert(
            "root".to_string(),
            Node {
                file: DriveFile {
                    id: "root".into(),
                    name: "My Drive".into(),
                    mime_type: FOLDER_MIME_TYPE.into(),
                    ..Default::default()
                },
                bytes: vec![],
            },
        );
        FakeDrive {
            state: Mutex::new(State {
                nodes,
                order: vec!["root".into()],
                next_id: 1,
                clock: 1_700_000_000_000,
                sessions: HashMap::new(),
                next_session: 1,
                faults: vec![],
                page_size: 1000,
                requests: vec![],
                quota_limit: Some(15_000_000_000),
                other_usage: 0,
            }),
        }
    }

    /// The storage limit (`None`: unlimited) and bytes used outside Drive (Gmail, Photos).
    pub fn set_quota(&self, limit: Option<u64>, other_usage: u64) {
        let mut s = self.state.lock().unwrap();
        s.quota_limit = limit;
        s.other_usage = other_usage;
    }

    /// Splits listings into pages of this size, to exercise pagination.
    pub fn set_page_size(&self, n: usize) {
        self.state.lock().unwrap().page_size = n;
    }

    /// The next `times` requests with `method` whose URL contains `url_contains` fail with `fault`.
    pub fn inject(&self, method: Method, url_contains: &str, fault: Fault, times: usize) {
        self.state.lock().unwrap().faults.push(Injected {
            method,
            url_contains: url_contains.into(),
            fault,
            remaining: times,
        });
    }

    pub fn requests(&self) -> Vec<(Method, String)> {
        self.state.lock().unwrap().requests.clone()
    }

    pub fn clear_requests(&self) {
        self.state.lock().unwrap().requests.clear();
    }

    // ---- "Drive website" helpers: change Drive like the user or another device would ----

    pub fn add_folder(&self, parent: &str, name: &str, props: &[(&str, &str)]) -> String {
        let mut s = self.state.lock().unwrap();
        s.insert(parent, name, FOLDER_MIME_TYPE, vec![], props)
    }

    pub fn add_file(&self, parent: &str, name: &str, content: &str) -> String {
        let mut s = self.state.lock().unwrap();
        s.insert(
            parent,
            name,
            DEFAULT_MIME_TYPE,
            content.as_bytes().to_vec(),
            &[],
        )
    }

    pub fn add_google_doc(&self, parent: &str, name: &str) -> String {
        let mut s = self.state.lock().unwrap();
        s.insert(
            parent,
            name,
            "application/vnd.google-apps.document",
            vec![],
            &[],
        )
    }

    pub fn edit(&self, id: &str, content: &str) {
        let mut s = self.state.lock().unwrap();
        let t = s.tick();
        let n = s.nodes.get_mut(id).expect("file");
        n.bytes = content.as_bytes().to_vec();
        n.file.size = Some(n.bytes.len().to_string());
        n.file.md5_checksum = Some(md5_hex(&n.bytes));
        n.file.version = Some(
            (n.file
                .version
                .as_deref()
                .unwrap_or("1")
                .parse::<i64>()
                .unwrap()
                + 1)
            .to_string(),
        );
        n.file.modified_time = Some(rfc3339(t));
    }

    pub fn rename(&self, id: &str, name: &str) {
        let mut s = self.state.lock().unwrap();
        s.nodes.get_mut(id).expect("file").file.name = name.into();
        s.bump(id);
    }

    pub fn set_trashed(&self, id: &str, trashed: bool) {
        let mut s = self.state.lock().unwrap();
        s.nodes.get_mut(id).expect("file").file.trashed = trashed;
    }

    pub fn delete_forever(&self, id: &str) {
        let mut s = self.state.lock().unwrap();
        s.nodes.remove(id);
        s.order.retain(|i| i != id);
    }

    pub fn file(&self, id: &str) -> Option<DriveFile> {
        self.state
            .lock()
            .unwrap()
            .nodes
            .get(id)
            .map(|n| n.file.clone())
    }

    /// The stored bytes of a file, exactly (encrypted files aren't text).
    pub fn bytes(&self, id: &str) -> Option<Vec<u8>> {
        self.state
            .lock()
            .unwrap()
            .nodes
            .get(id)
            .map(|n| n.bytes.clone())
    }

    pub fn content(&self, id: &str) -> Option<String> {
        self.state
            .lock()
            .unwrap()
            .nodes
            .get(id)
            .map(|n| String::from_utf8_lossy(&n.bytes).into_owned())
    }

    /// Live children of `parent`: name → id.
    pub fn children(&self, parent: &str) -> BTreeMap<String, String> {
        let s = self.state.lock().unwrap();
        s.order
            .iter()
            .map(|id| &s.nodes[id])
            .filter(|n| !n.file.trashed && n.file.parents.iter().any(|p| p == parent))
            .map(|n| (n.file.name.clone(), n.file.id.clone()))
            .collect()
    }

    pub fn open_sessions(&self) -> usize {
        self.state.lock().unwrap().sessions.len()
    }
}

impl State {
    fn tick(&mut self) -> i64 {
        self.clock += 1000;
        self.clock
    }

    fn insert(
        &mut self,
        parent: &str,
        name: &str,
        mime: &str,
        bytes: Vec<u8>,
        props: &[(&str, &str)],
    ) -> String {
        let id = format!("d{:04}", self.next_id);
        self.next_id += 1;
        let t = rfc3339(self.tick());
        let is_folder = mime == FOLDER_MIME_TYPE;
        let native = mime.starts_with("application/vnd.google-apps.");
        let file = DriveFile {
            id: id.clone(),
            name: name.into(),
            mime_type: mime.into(),
            size: (!is_folder && !native).then(|| bytes.len().to_string()),
            md5_checksum: (!is_folder && !native).then(|| md5_hex(&bytes)),
            version: Some("1".into()),
            modified_time: Some(t.clone()),
            created_time: Some(t),
            parents: vec![parent.into()],
            trashed: false,
            app_properties: props
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        };
        self.nodes.insert(id.clone(), Node { file, bytes });
        self.order.push(id.clone());
        id
    }

    fn bump(&mut self, id: &str) {
        let t = self.tick();
        let n = self.nodes.get_mut(id).expect("file");
        let v = n
            .file
            .version
            .as_deref()
            .unwrap_or("1")
            .parse::<i64>()
            .unwrap_or(1)
            + 1;
        n.file.version = Some(v.to_string());
        n.file.modified_time = Some(rfc3339(t));
    }

    fn take_fault(&mut self, request: &Request) -> Option<Fault> {
        let full = format!(
            "{}?{}",
            request.url,
            request
                .query
                .iter()
                .map(|(k, v)| format!("{k}={v}"))
                .collect::<Vec<_>>()
                .join("&")
        );
        let f = self.faults.iter_mut().find(|f| {
            f.remaining > 0 && f.method == request.method && full.contains(&f.url_contains)
        })?;
        f.remaining -= 1;
        Some(f.fault.clone())
    }

    fn list(&self, q: &str, page_token: Option<&str>) -> Reply {
        let filter = Query::parse(q);
        let matching: Vec<DriveFile> = self
            .order
            .iter()
            .map(|id| &self.nodes[id].file)
            .filter(|f| filter.matches(f))
            .cloned()
            .collect();
        let start: usize = page_token.and_then(|t| t.parse().ok()).unwrap_or(0);
        let end = (start + self.page_size).min(matching.len());
        let next = (end < matching.len()).then(|| end.to_string());
        reply_json(
            200,
            &DriveFileList {
                files: matching[start..end].to_vec(),
                next_page_token: next,
            },
        )
    }
}

/// The three query shapes [`crate::client::query`] builds.
struct Query {
    parents: Vec<String>,
    name: Option<String>,
    tag: Option<(String, String)>,
    folders_only: bool,
    not_trashed: bool,
}

impl Query {
    fn parse(q: &str) -> Query {
        let literals = literals(q);
        let mut query = Query {
            parents: vec![],
            name: None,
            tag: None,
            folders_only: false,
            not_trashed: q.contains("trashed = false"),
        };
        if q.contains("appProperties has") {
            query.folders_only = true;
            // [mimeType, key, value]
            query.tag = Some((literals[1].clone(), literals[2].clone()));
            return query;
        }
        let mut rest = q;
        for lit in &literals {
            let quoted = crate::client::query::literal(lit);
            let Some(pos) = rest.find(&quoted) else {
                continue;
            };
            let after = &rest[pos + quoted.len()..];
            let before = &rest[..pos];
            if after.trim_start().starts_with("in parents") {
                query.parents.push(lit.clone());
            } else if before.trim_end().ends_with("name =") {
                query.name = Some(lit.clone());
            }
            rest = &rest[pos + quoted.len()..];
        }
        query
    }

    fn matches(&self, f: &DriveFile) -> bool {
        if self.not_trashed && f.trashed {
            return false;
        }
        if self.folders_only && f.mime_type != FOLDER_MIME_TYPE {
            return false;
        }
        if let Some((k, v)) = &self.tag
            && f.app_properties.get(k) != Some(v)
        {
            return false;
        }
        if !self.parents.is_empty() && !f.parents.iter().any(|p| self.parents.contains(p)) {
            return false;
        }
        if let Some(n) = &self.name
            && &f.name != n
        {
            return false;
        }
        f.id != "root"
    }
}

/// Unescaped contents of every '...' literal, in order.
fn literals(q: &str) -> Vec<String> {
    let mut out = vec![];
    let mut chars = q.chars();
    while let Some(c) = chars.next() {
        if c != '\'' {
            continue;
        }
        let mut lit = String::new();
        while let Some(c) = chars.next() {
            match c {
                '\\' => {
                    if let Some(n) = chars.next() {
                        lit.push(n);
                    }
                }
                '\'' => break,
                c => lit.push(c),
            }
        }
        out.push(lit);
    }
    out
}

impl Transport for FakeDrive {
    fn send(
        &self,
        request: &Request,
        sink: Option<&mut dyn Write>,
    ) -> Result<Reply, TransportError> {
        let mut s = self.state.lock().unwrap();
        s.requests.push((request.method, request.url.clone()));
        match s.take_fault(request) {
            Some(Fault::Transport) => return Err(TransportError("connection reset".into())),
            Some(Fault::Status(code, reason)) => {
                return Ok(error(code, reason.unwrap_or("backendError"), "injected"));
            }
            None => {}
        }
        let path = request
            .url
            .strip_prefix(FAKE_BASE_URL)
            .unwrap_or(&request.url)
            .to_string();
        let q = |k: &str| {
            request
                .query
                .iter()
                .find(|(key, _)| key == k)
                .map(|(_, v)| v.as_str())
        };

        if let Some(session) = path.strip_prefix("/upload-session/") {
            return Ok(s.session_request(session, request));
        }
        if path == "/drive/v3/about" {
            let (mut usage, mut trash) = (s.other_usage, 0u64);
            for n in s.nodes.values() {
                usage += n.bytes.len() as u64;
                if n.file.trashed {
                    trash += n.bytes.len() as u64;
                }
            }
            let mut quota = serde_json::json!({
                "usage": usage.to_string(),
                "usageInDriveTrash": trash.to_string(),
            });
            if let Some(limit) = s.quota_limit {
                quota["limit"] = serde_json::json!(limit.to_string());
            }
            return Ok(reply_json(
                200,
                &serde_json::json!({ "storageQuota": quota }),
            ));
        }
        if path == "/drive/v3/files" {
            return Ok(match request.method {
                Method::Get => s.list(q("q").unwrap_or(""), q("pageToken")),
                Method::Post => {
                    let m: DriveFileMetadata = serde_json::from_slice(&request.body).unwrap();
                    let parent = m
                        .parents
                        .as_ref()
                        .and_then(|p| p.first())
                        .cloned()
                        .unwrap_or("root".into());
                    if !s.nodes.contains_key(&parent) {
                        return Ok(error(404, "notFound", "parent not found"));
                    }
                    let props: Vec<(String, String)> = m
                        .app_properties
                        .clone()
                        .unwrap_or_default()
                        .into_iter()
                        .collect();
                    let props_ref: Vec<(&str, &str)> = props
                        .iter()
                        .map(|(k, v)| (k.as_str(), v.as_str()))
                        .collect();
                    let id = s.insert(
                        &parent,
                        m.name.as_deref().unwrap_or(""),
                        m.mime_type.as_deref().unwrap_or(DEFAULT_MIME_TYPE),
                        vec![],
                        &props_ref,
                    );
                    reply_json(200, &s.nodes[&id].file)
                }
                _ => error(405, "badRequest", "method"),
            });
        }
        if path == "/upload/drive/v3/files" || path.starts_with("/upload/drive/v3/files/") {
            let target = path
                .strip_prefix("/upload/drive/v3/files/")
                .map(url_unescape);
            if let Some(id) = &target
                && !s.nodes.contains_key(id)
            {
                return Ok(error(404, "notFound", "file not found"));
            }
            let metadata: DriveFileMetadata =
                serde_json::from_slice(&request.body).unwrap_or_default();
            let sid = format!("s{}", s.next_session);
            s.next_session += 1;
            s.sessions.insert(
                sid.clone(),
                Session {
                    target,
                    metadata,
                    received: vec![],
                },
            );
            return Ok(Reply {
                status: 200,
                headers: vec![(
                    "Location".into(),
                    format!("{FAKE_BASE_URL}/upload-session/{sid}"),
                )],
                body: vec![],
            });
        }
        if let Some(id) = path.strip_prefix("/drive/v3/files/") {
            let id = url_unescape(id);
            let Some(node) = s.nodes.get(&id).cloned() else {
                return Ok(error(404, "notFound", "File not found"));
            };
            return Ok(match request.method {
                Method::Get if q("alt") == Some("media") => {
                    match sink {
                        Some(sink) => sink
                            .write_all(&node.bytes)
                            .map_err(|e| TransportError(e.to_string()))?,
                        None => {
                            return Ok(Reply {
                                status: 200,
                                headers: vec![],
                                body: node.bytes,
                            });
                        }
                    }
                    Reply {
                        status: 200,
                        headers: vec![],
                        body: vec![],
                    }
                }
                Method::Get => reply_json(200, &node.file),
                Method::Patch => {
                    let m: DriveFileMetadata =
                        serde_json::from_slice(&request.body).unwrap_or_default();
                    {
                        let n = s.nodes.get_mut(&id).unwrap();
                        if let Some(name) = m.name {
                            n.file.name = name;
                        }
                        if let Some(t) = m.trashed {
                            n.file.trashed = t;
                        }
                        if let Some(remove) = q("removeParents") {
                            let gone: Vec<&str> = remove.split(',').collect();
                            n.file.parents.retain(|p| !gone.contains(&p.as_str()));
                        }
                        if let Some(add) = q("addParents") {
                            n.file.parents.push(add.to_string());
                        }
                    }
                    s.bump(&id);
                    reply_json(200, &s.nodes[&id].file)
                }
                _ => error(405, "badRequest", "method"),
            });
        }
        Ok(error(404, "notFound", "no such endpoint"))
    }
}

impl State {
    fn session_request(&mut self, sid: &str, request: &Request) -> Reply {
        if request.method == Method::Delete {
            self.sessions.remove(sid);
            return Reply {
                status: 204,
                ..Default::default()
            };
        }
        let Some(session) = self.sessions.get_mut(sid) else {
            return error(404, "notFound", "session expired");
        };
        // Content-Range: "bytes a-b/total", "bytes a-b/*" or "bytes */total".
        let range = request
            .header_value("Content-Range")
            .unwrap_or("")
            .trim_start_matches("bytes ")
            .to_string();
        let (span, total) = range.split_once('/').unwrap_or(("*", "*"));
        if span != "*" {
            let start: usize = span.split('-').next().unwrap().parse().unwrap();
            if start == session.received.len() {
                session.received.extend_from_slice(&request.body);
            } else if start < session.received.len() {
                session.received.truncate(start);
                session.received.extend_from_slice(&request.body);
            } else {
                return error(400, "badRequest", "gap in upload");
            }
        }
        let complete = total != "*" && total.parse::<usize>().ok() == Some(session.received.len());
        if !complete {
            let headers = if session.received.is_empty() {
                vec![]
            } else {
                vec![(
                    "Range".into(),
                    format!("bytes=0-{}", session.received.len() - 1),
                )]
            };
            return Reply {
                status: 308,
                headers,
                body: vec![],
            };
        }
        let session = self.sessions.remove(sid).unwrap();
        let id = match session.target {
            Some(id) => id,
            None => {
                let parent = session
                    .metadata
                    .parents
                    .as_ref()
                    .and_then(|p| p.first())
                    .cloned()
                    .unwrap_or("root".into());
                self.insert(
                    &parent,
                    session.metadata.name.as_deref().unwrap_or(""),
                    DEFAULT_MIME_TYPE,
                    vec![],
                    &[],
                )
            }
        };
        let is_new = self.nodes[&id].bytes.is_empty()
            && self.nodes[&id].file.version.as_deref() == Some("1");
        {
            let n = self.nodes.get_mut(&id).unwrap();
            n.bytes = session.received;
            n.file.size = Some(n.bytes.len().to_string());
            n.file.md5_checksum = Some(md5_hex(&n.bytes));
        }
        if !is_new {
            self.bump(&id);
        }
        {
            let file = &mut self.nodes.get_mut(&id).unwrap().file;
            if let Some(mt) = session.metadata.modified_time {
                file.modified_time = Some(mt);
            }
            if let Some(mime) = session.metadata.mime_type {
                file.mime_type = mime;
            }
            if let Some(props) = session.metadata.app_properties {
                file.app_properties.extend(props);
            }
        }
        reply_json(200, &self.nodes[&id].file)
    }
}

fn url_unescape(s: &str) -> String {
    url::form_urlencoded::parse(format!("x={s}").as_bytes())
        .next()
        .map(|(_, v)| v.into_owned())
        .unwrap_or_default()
}
