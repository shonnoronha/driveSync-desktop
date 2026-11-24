//! Google sign-in for the desktop.
//!
//! The installed-app flow: a one-shot listener on `127.0.0.1:<random port>`, the system browser opened at Google's
//! consent page with a PKCE (S256) challenge and a random `state`, the code exchanged for tokens, and only the
//! refresh token kept, in the OS keyring. Access tokens live in memory. The OAuth client must be a "Desktop app"
//! client in the same Google Cloud project as the Android app, so both see the same `drive.file` files.

pub mod keystore;

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use drivesync_core::{CancelFlag, StoreError, StoreResult};
use drivesync_drive::AuthProvider;
use drivesync_drive::http::{Method, Reply, Request, ReqwestTransport, Transport};
use rand::Rng;
use rand::distributions::Alphanumeric;
use serde::Deserialize;
use sha2::{Digest, Sha256};

pub use keystore::{KeyringStore, MemoryStore, TokenStore};

pub const AUTH_ENDPOINT: &str = "https://accounts.google.com/o/oauth2/v2/auth";
pub const TOKEN_ENDPOINT: &str = "https://oauth2.googleapis.com/token";
pub const REVOKE_ENDPOINT: &str = "https://oauth2.googleapis.com/revoke";
pub const DRIVE_FILE_SCOPE: &str = "https://www.googleapis.com/auth/drive.file";
pub const SCOPES: &str = "openid email https://www.googleapis.com/auth/drive.file";

/// The OAuth "Desktop app" client. Google issues a secret for these but does not treat it as confidential;
/// PKCE protects the flow. Still never committed: it comes from `local.properties` or CI secrets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientConfig {
    pub client_id: String,
    pub client_secret: String,
    pub auth_endpoint: String,
    pub token_endpoint: String,
    pub revoke_endpoint: String,
}

impl ClientConfig {
    /// The client baked in at build time, unless `DRIVESYNC_CLIENT_ID` / `DRIVESYNC_CLIENT_SECRET` override it.
    pub fn built_in() -> Self {
        let id = std::env::var("DRIVESYNC_CLIENT_ID")
            .unwrap_or_else(|_| env!("DRIVESYNC_BUILT_CLIENT_ID").to_string());
        let secret = std::env::var("DRIVESYNC_CLIENT_SECRET")
            .unwrap_or_else(|_| env!("DRIVESYNC_BUILT_CLIENT_SECRET").to_string());
        Self::google(id, secret)
    }

    pub fn google(client_id: String, client_secret: String) -> Self {
        ClientConfig {
            client_id,
            client_secret,
            auth_endpoint: AUTH_ENDPOINT.into(),
            token_endpoint: TOKEN_ENDPOINT.into(),
            revoke_endpoint: REVOKE_ENDPOINT.into(),
        }
    }

    pub fn is_configured(&self) -> bool {
        !self.client_id.trim().is_empty()
    }
}

/// PKCE verifier and S256 challenge (RFC 7636).
pub struct Pkce {
    pub verifier: String,
    pub challenge: String,
}

impl Pkce {
    pub fn new() -> Self {
        let verifier: String = rand::thread_rng()
            .sample_iter(&Alphanumeric)
            .take(64)
            .map(char::from)
            .collect();
        Self::from_verifier(verifier)
    }

    pub fn from_verifier(verifier: String) -> Self {
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        Pkce {
            verifier,
            challenge,
        }
    }
}

impl Default for Pkce {
    fn default() -> Self {
        Self::new()
    }
}

fn random_state() -> String {
    rand::thread_rng()
        .sample_iter(&Alphanumeric)
        .take(32)
        .map(char::from)
        .collect()
}

#[derive(Debug, Deserialize)]
struct TokenResponse {
    access_token: String,
    #[serde(default)]
    expires_in: u64,
    refresh_token: Option<String>,
    id_token: Option<String>,
}

#[derive(Debug, Deserialize)]
struct TokenError {
    error: String,
    #[serde(default)]
    error_description: String,
}

/// Who signed in, from the ID token (it came straight from Google's token endpoint over TLS).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Account {
    /// Google's stable account id (`sub`).
    pub id: String,
    pub email: String,
}

pub fn account_from_id_token(id_token: &str) -> Option<Account> {
    let payload = id_token.split('.').nth(1)?;
    let bytes = URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok()?;
    let v: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    Some(Account {
        id: v.get("sub")?.as_str()?.to_string(),
        email: v
            .get("email")
            .and_then(|e| e.as_str())
            .unwrap_or("")
            .to_string(),
    })
}

fn form(pairs: &[(&str, &str)]) -> Vec<u8> {
    url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(pairs)
        .finish()
        .into_bytes()
}

fn post_form(transport: &dyn Transport, url: &str, pairs: &[(&str, &str)]) -> StoreResult<Reply> {
    let request = Request::new(Method::Post, url)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(form(pairs));
    transport
        .send(&request, None)
        .map_err(|e| StoreError::io(format!("network error: {}", e.0)))
}

/// The result of an interactive sign-in.
pub struct SignedIn {
    pub account: Account,
    pub refresh_token: String,
    access: Option<(String, Instant)>,
}

/// The browser half of the sign-in: everything up to the authorization code.
pub struct LoopbackFlow {
    listener: TcpListener,
    pub redirect_uri: String,
    pub auth_url: String,
    state: String,
    pkce: Pkce,
}

impl LoopbackFlow {
    pub fn start(config: &ClientConfig) -> StoreResult<LoopbackFlow> {
        if !config.is_configured() {
            return Err(StoreError::auth(
                "This build has no Google sign-in client. Add drivesync.desktopClientId and drivesync.desktopClientSecret to local.properties and rebuild.",
            ));
        }
        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|e| StoreError::io(format!("can't open a local port for sign-in: {e}")))?;
        let port = listener
            .local_addr()
            .map_err(|e| StoreError::io(e.to_string()))?
            .port();
        let redirect_uri = format!("http://127.0.0.1:{port}");
        let state = random_state();
        let pkce = Pkce::new();
        let mut url =
            url::Url::parse(&config.auth_endpoint).map_err(|e| StoreError::io(e.to_string()))?;
        url.query_pairs_mut()
            .append_pair("client_id", &config.client_id)
            .append_pair("redirect_uri", &redirect_uri)
            .append_pair("response_type", "code")
            .append_pair("scope", SCOPES)
            .append_pair("code_challenge", &pkce.challenge)
            .append_pair("code_challenge_method", "S256")
            .append_pair("state", &state)
            .append_pair("access_type", "offline")
            .append_pair("prompt", "consent");
        Ok(LoopbackFlow {
            listener,
            redirect_uri,
            auth_url: url.to_string(),
            state,
            pkce,
        })
    }

    /// Waits for the browser to come back with the code (one matching request), up to `timeout`.
    pub fn wait_for_code(&self, timeout: Duration, cancel: &CancelFlag) -> StoreResult<String> {
        self.listener
            .set_nonblocking(true)
            .map_err(|e| StoreError::io(e.to_string()))?;
        let deadline = Instant::now() + timeout;
        loop {
            cancel.check()?;
            if Instant::now() > deadline {
                return Err(StoreError::auth("Sign-in timed out. Please try again."));
            }
            match self.listener.accept() {
                Ok((stream, _)) => {
                    if let Some(result) = self.handle(stream) {
                        return result;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(100))
                }
                Err(e) => return Err(StoreError::io(format!("sign-in listener failed: {e}"))),
            }
        }
    }

    /// `None` for requests that are not the redirect (favicon, wrong state): keep waiting.
    fn handle(&self, mut stream: TcpStream) -> Option<StoreResult<String>> {
        let _ = stream.set_nonblocking(false);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let mut line = String::new();
        BufReader::new(&stream).read_line(&mut line).ok()?;
        let target = line.split_whitespace().nth(1)?.to_string();
        let url = url::Url::parse(&format!("http://127.0.0.1{target}")).ok()?;
        let params: std::collections::HashMap<String, String> =
            url.query_pairs().into_owned().collect();
        if params.get("state") != Some(&self.state) {
            respond(
                &mut stream,
                400,
                "This sign-in link is not from Drive Sync. You can close this tab.",
            );
            return None;
        }
        if let Some(error) = params.get("error") {
            respond(
                &mut stream,
                200,
                "Sign-in was cancelled. You can close this tab and return to Drive Sync.",
            );
            return Some(Err(StoreError::auth(format!(
                "Sign-in was not completed ({error})."
            ))));
        }
        let code = params.get("code")?.clone();
        respond(
            &mut stream,
            200,
            "You're signed in. You can close this tab and return to Drive Sync.",
        );
        Some(Ok(code))
    }

    /// Exchanges the code for tokens.
    pub fn finish(
        self,
        config: &ClientConfig,
        code: &str,
        transport: &dyn Transport,
    ) -> StoreResult<SignedIn> {
        let reply = post_form(
            transport,
            &config.token_endpoint,
            &[
                ("code", code),
                ("client_id", &config.client_id),
                ("client_secret", &config.client_secret),
                ("redirect_uri", &self.redirect_uri),
                ("grant_type", "authorization_code"),
                ("code_verifier", &self.pkce.verifier),
            ],
        )?;
        let tokens = parse_tokens(&reply)?;
        let refresh_token = tokens
            .refresh_token
            .ok_or_else(|| StoreError::auth("Google did not return a refresh token"))?;
        let account = tokens
            .id_token
            .as_deref()
            .and_then(account_from_id_token)
            .unwrap_or_default();
        let expiry = Instant::now() + Duration::from_secs(tokens.expires_in.max(60));
        Ok(SignedIn {
            account,
            refresh_token,
            access: Some((tokens.access_token, expiry)),
        })
    }
}

fn respond(stream: &mut TcpStream, status: u16, message: &str) {
    let body = format!(
        "<!doctype html><meta charset=utf-8><title>Drive Sync</title><body style=\"font-family:sans-serif;margin:4em auto;max-width:32em;text-align:center\"><h2>Drive Sync</h2><p>{message}</p></body>"
    );
    let _ = write!(
        stream,
        "HTTP/1.1 {status} OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

fn parse_tokens(reply: &Reply) -> StoreResult<TokenResponse> {
    if reply.is_success() {
        return serde_json::from_slice(&reply.body)
            .map_err(|e| StoreError::io(format!("unexpected token response: {e}")));
    }
    match serde_json::from_slice::<TokenError>(&reply.body) {
        // The refresh token was revoked, expired, or the consent screen is in "Testing" (7-day tokens).
        Ok(e) if e.error == "invalid_grant" => Err(StoreError::auth(
            "Your Google sign-in expired or was revoked. Please sign in again.",
        )),
        Ok(e) if e.error == "invalid_client" || e.error == "unauthorized_client" => {
            Err(StoreError::auth(format!(
                "Google rejected this app's sign-in client ({}).",
                e.error_description
            )))
        }
        Ok(e) => Err(StoreError::io(format!(
            "token request failed: {} {}",
            e.error, e.error_description
        ))),
        Err(_) => Err(StoreError::io(format!(
            "token request failed: HTTP {}",
            reply.status
        ))),
    }
}

/// The access-token source for background syncs: refreshes from the stored refresh token as needed.
pub struct GoogleAuth {
    config: ClientConfig,
    store: Arc<dyn TokenStore>,
    transport: Arc<dyn Transport>,
    access: Mutex<Option<(String, Instant)>>,
}

impl GoogleAuth {
    pub fn new(config: ClientConfig, store: Arc<dyn TokenStore>) -> Self {
        Self::with_transport(config, store, Arc::new(ReqwestTransport::new()))
    }

    pub fn with_transport(
        config: ClientConfig,
        store: Arc<dyn TokenStore>,
        transport: Arc<dyn Transport>,
    ) -> Self {
        GoogleAuth {
            config,
            store,
            transport,
            access: Mutex::new(None),
        }
    }

    pub fn config(&self) -> &ClientConfig {
        &self.config
    }

    pub fn transport(&self) -> &dyn Transport {
        self.transport.as_ref()
    }

    pub fn is_signed_in(&self) -> bool {
        self.store.load().ok().flatten().is_some()
    }

    /// Stores a fresh interactive sign-in. Fails if the keyring refuses: v1 never writes tokens to a plain file.
    pub fn complete_sign_in(&self, signed_in: SignedIn) -> StoreResult<Account> {
        self.store.save(&signed_in.refresh_token)?;
        *self.access.lock().unwrap() = signed_in.access;
        Ok(signed_in.account)
    }

    /// Revokes (best effort when offline) and forgets every token.
    pub fn sign_out(&self) -> StoreResult<()> {
        if let Ok(Some(token)) = self.store.load() {
            let _ = post_form(
                self.transport.as_ref(),
                &self.config.revoke_endpoint,
                &[("token", &token)],
            );
        }
        *self.access.lock().unwrap() = None;
        self.store.delete()
    }

    fn refresh(&self) -> StoreResult<(String, Instant)> {
        let refresh = self
            .store
            .load()?
            .ok_or_else(|| StoreError::auth("Not signed in to Google"))?;
        let reply = post_form(
            self.transport.as_ref(),
            &self.config.token_endpoint,
            &[
                ("client_id", &self.config.client_id),
                ("client_secret", &self.config.client_secret),
                ("refresh_token", &refresh),
                ("grant_type", "refresh_token"),
            ],
        )?;
        let tokens = parse_tokens(&reply)?;
        if let Some(rotated) = &tokens.refresh_token {
            self.store.save(rotated)?;
        }
        Ok((
            tokens.access_token,
            Instant::now() + Duration::from_secs(tokens.expires_in.max(60)),
        ))
    }
}

impl AuthProvider for GoogleAuth {
    fn access_token(&self) -> StoreResult<String> {
        let mut access = self.access.lock().unwrap();
        if let Some((token, expiry)) = access.as_ref()
            && *expiry > Instant::now() + Duration::from_secs(120)
        {
            return Ok(token.clone());
        }
        let fresh = self.refresh()?;
        *access = Some(fresh.clone());
        Ok(fresh.0)
    }

    fn invalidate(&self, token: &str) {
        let mut access = self.access.lock().unwrap();
        if access.as_ref().is_some_and(|(t, _)| t == token) {
            *access = None;
        }
    }
}

/// Runs the whole interactive sign-in: opens the browser via `open_browser`, waits up to 5 minutes, stores the
/// refresh token. Blocking; call it off the UI thread.
pub fn sign_in(
    auth: &GoogleAuth,
    open_browser: impl FnOnce(&str) -> StoreResult<()>,
    cancel: &CancelFlag,
) -> StoreResult<Account> {
    let flow = LoopbackFlow::start(auth.config())?;
    open_browser(&flow.auth_url)?;
    let code = flow.wait_for_code(Duration::from_secs(300), cancel)?;
    let signed_in = flow.finish(auth.config(), &code, auth.transport())?;
    auth.complete_sign_in(signed_in)
}
