//! The HTTP layer: a tiny transport trait (real one on reqwest, a fake one for tests), access tokens, error
//! mapping and retries with backoff. Mirrors the phone's interceptors: auth → retry → network.

use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

use drivesync_core::{CancelFlag, StoreError, StoreResult};
use rand::Rng;
use serde::Deserialize;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    Patch,
    Put,
    Delete,
}

impl Method {
    /// A lost reply to these can be retried safely; a POST could create a second folder.
    pub fn is_idempotent(self) -> bool {
        !matches!(self, Method::Post)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Method::Get => "GET",
            Method::Post => "POST",
            Method::Patch => "PATCH",
            Method::Put => "PUT",
            Method::Delete => "DELETE",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Request {
    pub method: Method,
    /// Absolute URL without the query string.
    pub url: String,
    pub query: Vec<(String, String)>,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// The caller recovers failures itself (resumable upload chunks): no automatic retries.
    pub no_retry: bool,
}

impl Request {
    pub fn new(method: Method, url: impl Into<String>) -> Self {
        Request {
            method,
            url: url.into(),
            query: vec![],
            headers: vec![],
            body: vec![],
            no_retry: false,
        }
    }

    pub fn query(mut self, key: &str, value: impl Into<String>) -> Self {
        self.query.push((key.to_string(), value.into()));
        self
    }

    pub fn header(mut self, key: &str, value: impl Into<String>) -> Self {
        self.headers.push((key.to_string(), value.into()));
        self
    }

    pub fn json(mut self, value: &impl serde::Serialize) -> Self {
        self.body = serde_json::to_vec(value).expect("serializable");
        self.header("Content-Type", "application/json; charset=UTF-8")
    }

    pub fn body(mut self, bytes: Vec<u8>) -> Self {
        self.body = bytes;
        self
    }

    pub fn no_retry(mut self) -> Self {
        self.no_retry = true;
        self
    }

    pub fn header_value(&self, key: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.as_str())
    }
}

#[derive(Debug, Clone, Default)]
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    /// Empty when a successful body was streamed into the caller's sink.
    pub body: Vec<u8>,
}

impl Reply {
    pub fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub fn header(&self, key: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.as_str())
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.body).into_owned()
    }
}

/// A transport failure: no HTTP answer at all (connection refused, reset, timeout).
#[derive(Debug, Clone)]
pub struct TransportError(pub String);

/// Sends one request. When `sink` is given and the answer is 2xx, the body is streamed into it.
pub trait Transport: Send + Sync {
    fn send(
        &self,
        request: &Request,
        sink: Option<&mut dyn Write>,
    ) -> Result<Reply, TransportError>;
}

/// The real transport, on reqwest's blocking client with rustls.
pub struct ReqwestTransport {
    client: reqwest::blocking::Client,
}

impl ReqwestTransport {
    pub fn new() -> Self {
        let client = reqwest::blocking::Client::builder()
            .connect_timeout(Duration::from_secs(30))
            .timeout(Duration::from_secs(300))
            .user_agent(concat!("drive-sync-desktop/", env!("CARGO_PKG_VERSION")))
            .build()
            .expect("HTTP client");
        ReqwestTransport { client }
    }
}

impl Default for ReqwestTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl Transport for ReqwestTransport {
    fn send(
        &self,
        request: &Request,
        sink: Option<&mut dyn Write>,
    ) -> Result<Reply, TransportError> {
        let method =
            reqwest::Method::from_bytes(request.method.as_str().as_bytes()).expect("method");
        let mut builder = self
            .client
            .request(method, &request.url)
            .query(&request.query);
        for (k, v) in &request.headers {
            builder = builder.header(k, v);
        }
        if !request.body.is_empty()
            || matches!(request.method, Method::Put | Method::Post | Method::Patch)
        {
            builder = builder.body(request.body.clone());
        }
        let mut response = builder.send().map_err(|e| TransportError(e.to_string()))?;
        let status = response.status().as_u16();
        let headers = response
            .headers()
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or_default().to_string()))
            .collect();
        let mut body = Vec::new();
        match sink {
            Some(sink) if (200..300).contains(&status) => {
                response
                    .copy_to(sink)
                    .map_err(|e| TransportError(e.to_string()))?;
            }
            _ => {
                response
                    .copy_to(&mut body)
                    .map_err(|e| TransportError(e.to_string()))?;
            }
        }
        Ok(Reply {
            status,
            headers,
            body,
        })
    }
}

/// Supplies OAuth access tokens for Drive. Sign-in UI lives elsewhere; this is what background syncs use.
pub trait AuthProvider: Send + Sync {
    /// A currently valid access token. `AuthRequired` when only the user can fix it (FR-A4).
    fn access_token(&self) -> StoreResult<String>;

    /// Drops a token Drive rejected, so the next `access_token` call fetches a fresh one.
    fn invalidate(&self, token: &str);
}

/// A fixed token, for tests and the fake Drive.
pub struct StaticToken(pub String);

impl AuthProvider for StaticToken {
    fn access_token(&self) -> StoreResult<String> {
        Ok(self.0.clone())
    }

    fn invalidate(&self, _token: &str) {}
}

/// Exponential backoff with jitter. Attempt 0 is the first retry.
#[derive(Debug, Clone, Copy)]
pub struct BackoffPolicy {
    pub max_retries: u32,
    pub base_delay_ms: u64,
    pub max_delay_ms: u64,
}

impl Default for BackoffPolicy {
    fn default() -> Self {
        BackoffPolicy {
            max_retries: 5,
            base_delay_ms: 1_000,
            max_delay_ms: 32_000,
        }
    }
}

impl BackoffPolicy {
    /// No waiting at all, for tests.
    pub fn immediate() -> Self {
        BackoffPolicy {
            max_retries: 5,
            base_delay_ms: 0,
            max_delay_ms: 0,
        }
    }

    /// Delay before retry number `attempt`; a server `Retry-After` wins when it is longer.
    pub fn delay_ms(&self, attempt: u32, retry_after_ms: Option<u64>) -> u64 {
        let exponential = (self.base_delay_ms << attempt.min(20)).min(self.max_delay_ms);
        let jitter = if self.base_delay_ms > 0 {
            rand::thread_rng().gen_range(0..self.base_delay_ms)
        } else {
            0
        };
        (exponential + jitter).max(retry_after_ms.unwrap_or(0))
    }
}

#[derive(Deserialize, Default)]
struct ErrorBody {
    error: Option<ErrorDetails>,
}

#[derive(Deserialize, Default)]
struct ErrorDetails {
    #[serde(default)]
    message: String,
    #[serde(default)]
    errors: Vec<ErrorReason>,
}

#[derive(Deserialize, Default)]
struct ErrorReason {
    #[serde(default)]
    reason: String,
}

const RATE_LIMITS: [&str; 2] = ["rateLimitExceeded", "userRateLimitExceeded"];

pub fn error_reason(body: &[u8]) -> Option<String> {
    let parsed: ErrorBody = serde_json::from_slice(body).ok()?;
    parsed.error?.errors.into_iter().next().map(|r| r.reason)
}

/// Maps a Drive error answer to a store error.
pub fn to_error(what: &str, reply: &Reply) -> StoreError {
    let parsed: ErrorBody = serde_json::from_slice(&reply.body).unwrap_or_default();
    let details = parsed.error.unwrap_or_default();
    let reason = details.errors.first().map(|r| r.reason.clone());
    let message = if details.message.trim().is_empty() {
        "Drive request failed".to_string()
    } else {
        details.message
    };
    match (reply.status, reason.as_deref()) {
        (401, _) => StoreError::auth(format!("Drive rejected the access token: {message}")),
        (_, Some("storageQuotaExceeded")) => {
            StoreError::quota(format!("Google Drive is full: {message}"))
        }
        (429, _) => StoreError::io(format!("{what}: rate limited: {message}")),
        (_, Some(r)) if RATE_LIMITS.contains(&r) => {
            StoreError::io(format!("{what}: rate limited: {message}"))
        }
        (code, Some(r)) => StoreError::io(format!("{what}: HTTP {code} ({r}): {message}")),
        (code, None) => StoreError::io(format!("{what}: HTTP {code}: {message}")),
    }
}

/// Auth + retry + transport. Every Drive call goes through [`Http::send`].
pub struct Http {
    transport: Arc<dyn Transport>,
    auth: Arc<dyn AuthProvider>,
    pub(crate) backoff: BackoffPolicy,
    pub(crate) cancel: CancelFlag,
}

impl Http {
    pub fn new(
        transport: Arc<dyn Transport>,
        auth: Arc<dyn AuthProvider>,
        backoff: BackoffPolicy,
        cancel: CancelFlag,
    ) -> Self {
        Http {
            transport,
            auth,
            backoff,
            cancel,
        }
    }

    pub fn cancel_flag(&self) -> &CancelFlag {
        &self.cancel
    }

    /// Sends with the access token. On `401`: drop the token, fetch a fresh one and retry once.
    fn send_authorized(
        &self,
        request: &Request,
        sink: &mut dyn Write,
        stream: bool,
    ) -> StoreResult<Result<Reply, TransportError>> {
        let token = self.auth.access_token()?;
        let mut authorized = request
            .clone()
            .header("Authorization", format!("Bearer {token}"));
        let first = self
            .transport
            .send(&authorized, if stream { Some(&mut *sink) } else { None });
        match first {
            Ok(reply) if reply.status == 401 => {
                self.auth.invalidate(&token);
                let fresh = self.auth.access_token()?;
                authorized
                    .headers
                    .retain(|(k, _)| !k.eq_ignore_ascii_case("Authorization"));
                let retried = authorized.header("Authorization", format!("Bearer {fresh}"));
                Ok(self
                    .transport
                    .send(&retried, if stream { Some(&mut *sink) } else { None }))
            }
            other => Ok(other),
        }
    }

    /// Retries transient Drive failures with exponential backoff and jitter:
    /// - `429` and `403` rate limits: always, because Drive rejected the request without running it.
    /// - `5xx` and network errors: only for idempotent methods.
    ///
    /// Requests marked `no_retry` pass straight through.
    pub fn send(&self, request: &Request, sink: Option<&mut dyn Write>) -> StoreResult<Reply> {
        let mut null = std::io::sink();
        let stream = sink.is_some();
        let sink: &mut dyn Write = match sink {
            Some(s) => s,
            None => &mut null,
        };
        let mut attempt = 0;
        loop {
            self.cancel.check()?;
            let result = self.send_authorized(request, sink, stream)?;
            let retry_after = match &result {
                Ok(reply) => {
                    if request.no_retry
                        || attempt >= self.backoff.max_retries
                        || !self.should_retry(request, reply)
                    {
                        return Ok(reply.clone());
                    }
                    reply
                        .header("Retry-After")
                        .and_then(|v| v.parse::<u64>().ok())
                        .map(|s| s * 1000)
                }
                Err(e) => {
                    if request.no_retry
                        || !request.method.is_idempotent()
                        || attempt >= self.backoff.max_retries
                    {
                        return Err(StoreError::io(format!("network error: {}", e.0)));
                    }
                    None
                }
            };
            self.sleep(self.backoff.delay_ms(attempt, retry_after))?;
            attempt += 1;
        }
    }

    fn should_retry(&self, request: &Request, reply: &Reply) -> bool {
        match reply.status {
            429 => true,
            403 => error_reason(&reply.body).is_some_and(|r| RATE_LIMITS.contains(&r.as_str())),
            s if s >= 500 => request.method.is_idempotent(),
            _ => false,
        }
    }

    /// Sleeps in small steps so a cancel is noticed quickly.
    pub(crate) fn sleep(&self, ms: u64) -> StoreResult<()> {
        let mut left = ms;
        while left > 0 {
            self.cancel.check()?;
            let step = left.min(200);
            std::thread::sleep(Duration::from_millis(step));
            left -= step;
        }
        self.cancel.check()
    }
}
