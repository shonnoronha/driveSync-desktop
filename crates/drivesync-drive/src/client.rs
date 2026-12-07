//! Drive REST v3, the subset the app uses: typed files, pagination and resumable uploads. Knows nothing about
//! pairs or paths. Port of the phone's `DriveClient` and `ResumableUploader`.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::sync::Arc;

use chrono::{DateTime, SecondsFormat, Utc};
use drivesync_core::{FOLDER_MIME_TYPE, StoreError, StoreResult};
use serde::{Deserialize, Serialize};

use crate::http::{Http, Method, Reply, Request, to_error};

pub const BASE_URL: &str = "https://www.googleapis.com";
pub const MAX_PAGE_SIZE: u32 = 1000;
/// Partial-response field list (request only what is needed).
pub const FILE_FIELDS: &str = "id,name,mimeType,size,md5Checksum,version,modifiedTime,createdTime,parents,trashed,appProperties";
/// Resumable chunks must be multiples of 256 KiB (except the last one).
pub const CHUNK_GRANULARITY: usize = 256 * 1024;
pub const DEFAULT_CHUNK_SIZE: usize = 16 * CHUNK_GRANULARITY;

/// A Drive v3 `File` resource, limited to the fields this app requests. Drive sends int64 values as strings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct DriveFile {
    pub id: String,
    pub name: String,
    pub mime_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub md5_checksum: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modified_time: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub created_time: Option<String>,
    pub parents: Vec<String>,
    pub trashed: bool,
    pub app_properties: BTreeMap<String, String>,
}

/// Extra metadata sent with an upload. Private folders send both: their MIME type and the encrypted file's tags.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UploadExtras {
    pub mime_type: Option<String>,
    pub app_properties: BTreeMap<String, String>,
}

impl UploadExtras {
    fn apply(&self, metadata: &mut DriveFileMetadata) {
        metadata.mime_type = self.mime_type.clone();
        if !self.app_properties.is_empty() {
            metadata.app_properties = Some(self.app_properties.clone());
        }
    }
}

/// The account's storage, shared by Drive, Gmail and Photos.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StorageQuota {
    /// Bytes used across the account.
    pub usage: u64,
    /// `None` for unlimited storage.
    pub limit: Option<u64>,
    /// Bytes in Drive's trash (freed by emptying it).
    pub usage_in_drive_trash: u64,
}

impl StorageQuota {
    /// Used share of the limit, 0.0 to 1.0 (0.0 when unlimited).
    pub fn fraction_used(&self) -> f64 {
        match self.limit {
            Some(limit) if limit > 0 => (self.usage as f64 / limit as f64).min(1.0),
            _ => 0.0,
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct About {
    storage_quota: AboutQuota,
}

/// Drive sends these int64 values as strings.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AboutQuota {
    limit: Option<String>,
    usage: Option<String>,
    usage_in_drive_trash: Option<String>,
}

impl DriveFile {
    pub fn is_folder(&self) -> bool {
        self.mime_type == FOLDER_MIME_TYPE
    }
}

#[derive(Debug, Clone, Deserialize, Serialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct DriveFileList {
    pub files: Vec<DriveFile>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_page_token: Option<String>,
}

/// Request body for create/update. `None` fields are left out of the JSON, so they stay unchanged on update.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DriveFileMetadata {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parents: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub modified_time: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trashed: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app_properties: Option<BTreeMap<String, String>>,
}

pub fn rfc3339(epoch_millis: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(epoch_millis)
        .unwrap_or_default()
        .to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub fn epoch_millis(rfc3339: Option<&str>) -> i64 {
    rfc3339
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|d| d.timestamp_millis())
        .unwrap_or(0)
}

/// Builders for Drive `q` search strings. Values are escaped, so names with quotes cannot break the query.
pub mod query {
    use drivesync_core::FOLDER_MIME_TYPE;

    pub fn literal(value: &str) -> String {
        format!("'{}'", value.replace('\\', "\\\\").replace('\'', "\\'"))
    }

    pub fn children_of(parent_ids: &[String]) -> String {
        assert!(!parent_ids.is_empty(), "parent_ids must not be empty");
        let parents: Vec<String> = parent_ids
            .iter()
            .map(|p| format!("{} in parents", literal(p)))
            .collect();
        format!("({}) and trashed = false", parents.join(" or "))
    }

    pub fn child_named(parent_ids: &[String], name: &str) -> String {
        format!("{} and name = {}", children_of(parent_ids), literal(name))
    }

    pub fn folders_tagged(key: &str, value: &str) -> String {
        format!(
            "mimeType = {} and trashed = false and appProperties has {{ key={} and value={} }}",
            literal(FOLDER_MIME_TYPE),
            literal(key),
            literal(value)
        )
    }
}

/// Typed Drive calls on top of [`Http`].
pub struct DriveClient {
    http: Arc<Http>,
    base_url: String,
    chunk_size: usize,
}

impl DriveClient {
    pub fn new(http: Arc<Http>) -> Self {
        Self::with_base_url(http, BASE_URL)
    }

    pub fn with_base_url(http: Arc<Http>, base_url: &str) -> Self {
        DriveClient {
            http,
            base_url: base_url.trim_end_matches('/').to_string(),
            chunk_size: DEFAULT_CHUNK_SIZE,
        }
    }

    pub fn with_chunk_size(mut self, chunk_size: usize) -> Self {
        assert!(chunk_size > 0, "chunk size must be positive");
        self.chunk_size = chunk_size;
        self
    }

    pub fn http(&self) -> &Http {
        &self.http
    }

    fn files_url(&self) -> String {
        format!("{}/drive/v3/files", self.base_url)
    }

    fn file_url(&self, id: &str) -> String {
        format!("{}/drive/v3/files/{}", self.base_url, url_escape(id))
    }

    fn parse<T: for<'de> Deserialize<'de>>(what: &str, reply: Reply) -> StoreResult<T> {
        if !reply.is_success() {
            return Err(to_error(what, &reply));
        }
        serde_json::from_slice(&reply.body)
            .map_err(|e| StoreError::io(format!("{what}: unexpected response: {e}")))
    }

    /// Every page of a `files.list` query.
    pub fn list_all(&self, q: &str) -> StoreResult<Vec<DriveFile>> {
        let mut files = Vec::new();
        let mut page_token: Option<String> = None;
        loop {
            let mut request = Request::new(Method::Get, self.files_url())
                .query("q", q)
                .query("fields", format!("nextPageToken,files({FILE_FIELDS})"))
                .query("pageSize", MAX_PAGE_SIZE.to_string())
                .query("spaces", "drive");
            if let Some(t) = &page_token {
                request = request.query("pageToken", t.clone());
            }
            let page: DriveFileList = Self::parse("list files", self.http.send(&request, None)?)?;
            files.extend(page.files);
            page_token = page.next_page_token;
            if page_token.is_none() {
                return Ok(files);
            }
        }
    }

    /// The account's storage use and limit (`about.get`, allowed with any Drive scope).
    pub fn storage_quota(&self) -> StoreResult<StorageQuota> {
        let request = Request::new(Method::Get, format!("{}/drive/v3/about", self.base_url))
            .query("fields", "storageQuota(limit,usage,usageInDriveTrash)");
        let about: About = Self::parse("storage", self.http.send(&request, None)?)?;
        let number = |v: Option<String>| v.and_then(|v| v.parse::<u64>().ok());
        let q = about.storage_quota;
        Ok(StorageQuota {
            usage: number(q.usage).unwrap_or(0),
            limit: number(q.limit),
            usage_in_drive_trash: number(q.usage_in_drive_trash).unwrap_or(0),
        })
    }

    /// The file, or `None` when Drive says it does not exist (or this app cannot see it).
    pub fn get_or_none(&self, file_id: &str) -> StoreResult<Option<DriveFile>> {
        let request =
            Request::new(Method::Get, self.file_url(file_id)).query("fields", FILE_FIELDS);
        let reply = self.http.send(&request, None)?;
        if reply.status == 404 {
            return Ok(None);
        }
        Self::parse(&format!("get {file_id}"), reply).map(Some)
    }

    pub fn create_folder(
        &self,
        name: &str,
        parent_id: &str,
        app_properties: Option<BTreeMap<String, String>>,
    ) -> StoreResult<DriveFile> {
        let metadata = DriveFileMetadata {
            name: Some(name.into()),
            mime_type: Some(FOLDER_MIME_TYPE.into()),
            parents: Some(vec![parent_id.into()]),
            app_properties,
            ..Default::default()
        };
        let request = Request::new(Method::Post, self.files_url())
            .query("fields", FILE_FIELDS)
            .json(&metadata);
        Self::parse(
            &format!("create folder {name}"),
            self.http.send(&request, None)?,
        )
    }

    /// Renames and/or re-parents. Parents change only when `new_parent_id` differs from `old_parent_ids`.
    pub fn move_file(
        &self,
        file_id: &str,
        new_name: &str,
        new_parent_id: &str,
        old_parent_ids: &[String],
    ) -> StoreResult<DriveFile> {
        let reparent = !old_parent_ids.iter().any(|p| p == new_parent_id);
        let mut request = Request::new(Method::Patch, self.file_url(file_id))
            .query("fields", FILE_FIELDS)
            .json(&DriveFileMetadata {
                name: Some(new_name.into()),
                ..Default::default()
            });
        if reparent {
            request = request.query("addParents", new_parent_id);
            if !old_parent_ids.is_empty() {
                request = request.query("removeParents", old_parent_ids.join(","));
            }
        }
        Self::parse(&format!("move {file_id}"), self.http.send(&request, None)?)
    }

    /// Moves to Drive trash; never a permanent delete (rule 10).
    pub fn trash(&self, file_id: &str) -> StoreResult<DriveFile> {
        let request = Request::new(Method::Patch, self.file_url(file_id))
            .query("fields", FILE_FIELDS)
            .json(&DriveFileMetadata {
                trashed: Some(true),
                ..Default::default()
            });
        Self::parse(&format!("trash {file_id}"), self.http.send(&request, None)?)
    }

    pub fn download(&self, file_id: &str, sink: &mut dyn Write) -> StoreResult<()> {
        let request = Request::new(Method::Get, self.file_url(file_id)).query("alt", "media");
        let mut guarded = CancelWriter {
            inner: sink,
            http: &self.http,
        };
        let reply = self.http.send(&request, Some(&mut guarded))?;
        if !reply.is_success() {
            return Err(to_error(&format!("download {file_id}"), &reply));
        }
        Ok(())
    }

    /// Uploads a new file into `parent_id`. `None` when `verify` abandoned it.
    pub fn upload_new(
        &self,
        parent_id: &str,
        name: &str,
        modified_time: i64,
        content: &mut dyn Read,
        verify: &mut dyn FnMut() -> StoreResult<bool>,
    ) -> StoreResult<Option<DriveFile>> {
        self.upload_new_with(
            parent_id,
            name,
            modified_time,
            content,
            verify,
            &UploadExtras::default(),
        )
    }

    /// [`DriveClient::upload_new`] with a MIME type and properties.
    pub fn upload_new_with(
        &self,
        parent_id: &str,
        name: &str,
        modified_time: i64,
        content: &mut dyn Read,
        verify: &mut dyn FnMut() -> StoreResult<bool>,
        extras: &UploadExtras,
    ) -> StoreResult<Option<DriveFile>> {
        let mut metadata = DriveFileMetadata {
            name: Some(name.into()),
            parents: Some(vec![parent_id.into()]),
            modified_time: Some(rfc3339(modified_time)),
            ..Default::default()
        };
        extras.apply(&mut metadata);
        let request = Request::new(
            Method::Post,
            format!("{}/upload/drive/v3/files", self.base_url),
        )
        .query("uploadType", "resumable")
        .query("fields", FILE_FIELDS)
        .json(&metadata);
        let session = self.session_uri(&format!("start upload of {name}"), &request)?;
        self.upload_session(&session, content, verify)
    }

    /// Replaces the content of `file_id`, keeping its id. `None` when `verify` abandoned it.
    pub fn upload_replace(
        &self,
        file_id: &str,
        modified_time: i64,
        content: &mut dyn Read,
        verify: &mut dyn FnMut() -> StoreResult<bool>,
    ) -> StoreResult<Option<DriveFile>> {
        self.upload_replace_with(
            file_id,
            modified_time,
            content,
            verify,
            &UploadExtras::default(),
        )
    }

    /// [`DriveClient::upload_replace`] with a MIME type and properties (properties are merged into the file's).
    pub fn upload_replace_with(
        &self,
        file_id: &str,
        modified_time: i64,
        content: &mut dyn Read,
        verify: &mut dyn FnMut() -> StoreResult<bool>,
        extras: &UploadExtras,
    ) -> StoreResult<Option<DriveFile>> {
        let mut metadata = DriveFileMetadata {
            modified_time: Some(rfc3339(modified_time)),
            ..Default::default()
        };
        extras.apply(&mut metadata);
        let request = Request::new(
            Method::Patch,
            format!(
                "{}/upload/drive/v3/files/{}",
                self.base_url,
                url_escape(file_id)
            ),
        )
        .query("uploadType", "resumable")
        .query("fields", FILE_FIELDS)
        .json(&metadata);
        let session = self.session_uri(&format!("start upload to {file_id}"), &request)?;
        self.upload_session(&session, content, verify)
    }

    fn session_uri(&self, what: &str, request: &Request) -> StoreResult<String> {
        let reply = self.http.send(request, None)?;
        if !reply.is_success() {
            return Err(to_error(what, &reply));
        }
        reply
            .header("Location")
            .map(str::to_string)
            .ok_or_else(|| StoreError::io(format!("{what}: no upload session URI")))
    }

    // ---- Resumable upload protocol ----
    //
    // The final chunk is held back until the whole stream has been read; then `verify` runs, and only if it passes
    // is the final chunk sent, which is what creates the file revision. So a file that changed during the upload
    // never reaches Drive (rule 5). Chunk failures are recovered by asking the session how far it got.

    fn upload_session(
        &self,
        session: &str,
        content: &mut dyn Read,
        verify: &mut dyn FnMut() -> StoreResult<bool>,
    ) -> StoreResult<Option<DriveFile>> {
        let mut offset: u64 = 0;
        let mut current = self.read_chunk(content)?;
        loop {
            let next = if current.len() == self.chunk_size {
                self.read_chunk(content)?
            } else {
                Vec::new()
            };
            if next.is_empty() {
                if !verify()? {
                    self.cancel_session(session);
                    return Ok(None);
                }
                let total = offset + current.len() as u64;
                return match self.send_chunk(session, offset, &current, Some(total))? {
                    Sent::Finished(file) => Ok(Some(*file)),
                    _ => Err(StoreError::io("upload did not finish")),
                };
            }
            self.send_chunk(session, offset, &current, None)?;
            offset += current.len() as u64;
            current = next;
        }
    }

    /// Sends `bytes` starting at `offset`, resending whatever the server did not keep, until all are acknowledged.
    /// After a transport failure or a 5xx the session is asked how far it got (and that question is retried too).
    fn send_chunk(
        &self,
        session: &str,
        offset: u64,
        bytes: &[u8],
        total: Option<u64>,
    ) -> StoreResult<Sent> {
        let mut acknowledged = 0usize;
        let mut failures = 0u32;
        let mut need_status = false;
        loop {
            self.http.cancel.check()?;
            let attempt = if need_status {
                self.query_status(session, total)
            } else {
                self.put_range(session, offset, bytes, acknowledged, total)
            };
            let result = match attempt {
                Ok(sent) => sent,
                Err(e) if is_network(&e) => {
                    // The chunk may or may not have arrived, so ask the session next.
                    failures = self.fail_or_wait(failures, Some(e))?;
                    need_status = true;
                    continue;
                }
                Err(e) => return Err(e),
            };
            let was_status = std::mem::replace(&mut need_status, false);
            match result {
                Sent::Finished(f) => return Ok(Sent::Finished(f)),
                Sent::Partial(next_byte) => {
                    let received = next_byte as i64 - offset as i64;
                    if received < 0 {
                        return Err(StoreError::io("upload session lost earlier chunks"));
                    }
                    let received = (received as usize).min(bytes.len());
                    if received >= bytes.len() && total.is_none() {
                        return Ok(Sent::Partial(next_byte));
                    }
                    if !was_status && received <= acknowledged {
                        failures = self.fail_or_wait(failures, None)?;
                    }
                    acknowledged = received;
                }
                Sent::Retry => {
                    failures = self.fail_or_wait(failures, None)?;
                    need_status = true;
                }
            }
        }
    }

    fn put_range(
        &self,
        session: &str,
        offset: u64,
        bytes: &[u8],
        from: usize,
        total: Option<u64>,
    ) -> StoreResult<Sent> {
        let size = total.map(|t| t.to_string()).unwrap_or_else(|| "*".into());
        let remaining = bytes.len() - from;
        let range = if remaining == 0 {
            format!("bytes */{size}")
        } else {
            format!(
                "bytes {}-{}/{size}",
                offset + from as u64,
                offset + bytes.len() as u64 - 1
            )
        };
        let request = Request::new(Method::Put, session)
            .header("Content-Range", range)
            .body(bytes[from..].to_vec())
            .no_retry();
        self.interpret(self.http.send(&request, None)?)
    }

    fn query_status(&self, session: &str, total: Option<u64>) -> StoreResult<Sent> {
        let size = total.map(|t| t.to_string()).unwrap_or_else(|| "*".into());
        let request = Request::new(Method::Put, session)
            .header("Content-Range", format!("bytes */{size}"))
            .no_retry();
        self.interpret(self.http.send(&request, None)?)
    }

    fn interpret(&self, reply: Reply) -> StoreResult<Sent> {
        if reply.is_success() {
            if reply.body.iter().all(u8::is_ascii_whitespace) {
                return Err(StoreError::io("upload finished without a file"));
            }
            let file = serde_json::from_slice(&reply.body)
                .map_err(|e| StoreError::io(format!("upload: unexpected response: {e}")))?;
            return Ok(Sent::Finished(Box::new(file)));
        }
        if reply.status == 308 {
            // "Range: bytes=0-N" means bytes 0..N are stored; no header means nothing is stored yet.
            let last = reply
                .header("Range")
                .and_then(|r| r.rsplit('-').next())
                .and_then(|n| n.parse::<u64>().ok());
            return Ok(Sent::Partial(last.map(|l| l + 1).unwrap_or(0)));
        }
        if reply.status >= 500 {
            return Ok(Sent::Retry);
        }
        // 404/410: the session expired. The executor fails this action; the next run starts over.
        Err(to_error("upload", &reply))
    }

    fn fail_or_wait(&self, failures: u32, cause: Option<StoreError>) -> StoreResult<u32> {
        if failures >= self.http.backoff.max_retries {
            return Err(cause.unwrap_or_else(|| StoreError::io("upload made no progress")));
        }
        self.http
            .sleep(self.http.backoff.delay_ms(failures, None))?;
        Ok(failures + 1)
    }

    fn cancel_session(&self, session: &str) {
        // Unfinished sessions expire on their own after a week and never create a file.
        let _ = self
            .http
            .send(&Request::new(Method::Delete, session).no_retry(), None);
    }

    /// Reads up to `chunk_size` bytes; fewer only at the end of the stream.
    fn read_chunk(&self, content: &mut dyn Read) -> StoreResult<Vec<u8>> {
        let mut buffer = vec![0u8; self.chunk_size];
        let mut filled = 0;
        while filled < self.chunk_size {
            self.http.cancel.check()?;
            let n = content.read(&mut buffer[filled..])?;
            if n == 0 {
                break;
            }
            filled += n;
        }
        buffer.truncate(filled);
        Ok(buffer)
    }
}

fn is_network(e: &StoreError) -> bool {
    e.kind == drivesync_core::StoreErrorKind::Io && e.message.starts_with("network error")
}

enum Sent {
    Finished(Box<DriveFile>),
    Partial(u64),
    Retry,
}

/// Stops a download as soon as the run is cancelled.
struct CancelWriter<'a> {
    inner: &'a mut dyn Write,
    http: &'a Http,
}

impl Write for CancelWriter<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.http.cancel.check()?;
        self.inner.write(buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

fn url_escape(segment: &str) -> String {
    url::form_urlencoded::byte_serialize(segment.as_bytes())
        .collect::<String>()
        .replace('+', "%20")
}
