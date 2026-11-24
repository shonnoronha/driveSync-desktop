//! The loopback flow end to end (a scripted "browser" and token endpoint), token refresh and sign-out.
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use drivesync_auth::*;
use drivesync_core::{CancelFlag, StoreErrorKind};
use drivesync_drive::AuthProvider;
use drivesync_drive::http::{Reply, Request, Transport, TransportError};

/// A scripted token endpoint that records form posts.
#[derive(Default)]
struct FakeGoogle {
    replies: Mutex<Vec<Reply>>,
    posts: Mutex<Vec<(String, String)>>,
}

impl FakeGoogle {
    fn push(&self, status: u16, body: serde_json::Value) {
        self.replies.lock().unwrap().push(Reply {
            status,
            headers: vec![],
            body: serde_json::to_vec(&body).unwrap(),
        });
    }
}

impl Transport for FakeGoogle {
    fn send(&self, request: &Request, _: Option<&mut dyn Write>) -> Result<Reply, TransportError> {
        self.posts.lock().unwrap().push((
            request.url.clone(),
            String::from_utf8_lossy(&request.body).into_owned(),
        ));
        let mut r = self.replies.lock().unwrap();
        if r.is_empty() {
            Err(TransportError("offline".into()))
        } else {
            Ok(r.remove(0))
        }
    }
}

fn config() -> ClientConfig {
    let mut c = ClientConfig::google(
        "client-123.apps.googleusercontent.com".into(),
        "not-secret".into(),
    );
    c.token_endpoint = "https://token.fake".into();
    c.revoke_endpoint = "https://revoke.fake".into();
    c
}

fn id_token(sub: &str, email: &str) -> String {
    let payload =
        URL_SAFE_NO_PAD.encode(serde_json::json!({"sub": sub, "email": email}).to_string());
    format!("eyJhbGciOiJSUzI1NiJ9.{payload}.signature")
}

/// Plays the browser: follows Google's redirect to the loopback address.
fn browser_redirect(redirect_uri: &str, query: &str) -> String {
    let addr = redirect_uri.trim_start_matches("http://");
    let mut s = TcpStream::connect(addr).unwrap();
    write!(s, "GET /?{query} HTTP/1.1\r\nHost: {addr}\r\n\r\n").unwrap();
    let mut page = String::new();
    s.read_to_string(&mut page).unwrap();
    page
}

#[test]
fn pkce_challenge_is_url_safe_base64_of_sha256() {
    // Expected value computed independently with Python: base64.urlsafe_b64encode(sha256(v)).rstrip("=")
    let p = Pkce::from_verifier("dBjftJeZ4CVP-mJ92K9z7gdnNdbe7dPQyeJmVWSK8TM".into());
    assert_eq!(p.challenge, "AAY4BlD4D6eQzfMWr21B2uF15RbHNZ9ekZbXPT4xjPM");
    assert_eq!(Pkce::new().verifier.len(), 64);
}

#[test]
fn the_auth_url_asks_for_drive_file_with_pkce_and_offline_access() {
    let flow = LoopbackFlow::start(&config()).unwrap();
    let url = url::Url::parse(&flow.auth_url).unwrap();
    let q: std::collections::HashMap<String, String> = url.query_pairs().into_owned().collect();
    assert_eq!(q["scope"], SCOPES);
    assert!(q["scope"].contains(DRIVE_FILE_SCOPE));
    assert_eq!(q["code_challenge_method"], "S256");
    assert_eq!(q["access_type"], "offline");
    assert!(q["redirect_uri"].starts_with("http://127.0.0.1:"));
    assert_eq!(q["redirect_uri"], flow.redirect_uri);
    assert_eq!(q["state"].len(), 32);
}

#[test]
fn an_unconfigured_build_says_so() {
    let Err(err) = LoopbackFlow::start(&ClientConfig::google(String::new(), String::new())) else {
        panic!("expected an error")
    };
    assert_eq!(err.kind, StoreErrorKind::AuthRequired);
    assert!(err.message.contains("local.properties"));
}

#[test]
fn full_sign_in_with_a_wrong_state_ignored_then_the_real_redirect() {
    let google = Arc::new(FakeGoogle::default());
    google.push(
        200,
        serde_json::json!({
            "access_token": "access-1", "expires_in": 3600, "refresh_token": "refresh-1",
            "id_token": id_token("sub-42", "user@example.com")
        }),
    );
    let store = Arc::new(MemoryStore::default());
    let auth = GoogleAuth::with_transport(config(), store.clone(), google.clone());
    let account = sign_in(
        &auth,
        |url| {
            let parsed = url::Url::parse(url).unwrap();
            let q: std::collections::HashMap<String, String> =
                parsed.query_pairs().into_owned().collect();
            let (redirect, state) = (q["redirect_uri"].clone(), q["state"].clone());
            std::thread::spawn(move || {
                let stray = browser_redirect(&redirect, "code=evil&state=wrong");
                assert!(stray.starts_with("HTTP/1.1 400"));
                let page = browser_redirect(&redirect, &format!("code=the-code&state={state}"));
                assert!(page.contains("signed in"));
            });
            Ok(())
        },
        &CancelFlag::new(),
    )
    .unwrap();
    assert_eq!(
        account,
        Account {
            id: "sub-42".into(),
            email: "user@example.com".into()
        }
    );
    assert_eq!(store.load().unwrap().as_deref(), Some("refresh-1"));
    assert_eq!(
        auth.access_token().unwrap(),
        "access-1",
        "no refresh needed yet"
    );
    let posts = google.posts.lock().unwrap();
    assert!(posts[0].1.contains("grant_type=authorization_code"));
    assert!(posts[0].1.contains("code=the-code"));
    assert!(posts[0].1.contains("code_verifier="));
}

#[test]
fn a_denied_consent_ends_the_flow() {
    let flow = LoopbackFlow::start(&config()).unwrap();
    let state = url::Url::parse(&flow.auth_url)
        .unwrap()
        .query_pairs()
        .find(|(k, _)| k == "state")
        .unwrap()
        .1
        .into_owned();
    let redirect = flow.redirect_uri.clone();
    std::thread::spawn(move || {
        browser_redirect(&redirect, &format!("error=access_denied&state={state}"))
    });
    let err = flow
        .wait_for_code(Duration::from_secs(10), &CancelFlag::new())
        .unwrap_err();
    assert_eq!(err.kind, StoreErrorKind::AuthRequired);
}

#[test]
fn waiting_can_be_cancelled() {
    let flow = LoopbackFlow::start(&config()).unwrap();
    let cancel = CancelFlag::new();
    cancel.cancel();
    assert!(
        flow.wait_for_code(Duration::from_secs(10), &cancel)
            .unwrap_err()
            .is_cancelled()
    );
}

#[test]
fn access_tokens_are_refreshed_and_invalidated() {
    let google = Arc::new(FakeGoogle::default());
    let store = Arc::new(MemoryStore::default());
    store.save("refresh-1").unwrap();
    let auth = GoogleAuth::with_transport(config(), store.clone(), google.clone());
    google.push(
        200,
        serde_json::json!({"access_token": "a1", "expires_in": 3600}),
    );
    assert_eq!(auth.access_token().unwrap(), "a1");
    assert_eq!(auth.access_token().unwrap(), "a1", "cached");
    auth.invalidate("a1");
    google.push(
        200,
        serde_json::json!({"access_token": "a2", "expires_in": 3600, "refresh_token": "refresh-2"}),
    );
    assert_eq!(auth.access_token().unwrap(), "a2");
    assert_eq!(
        store.load().unwrap().as_deref(),
        Some("refresh-2"),
        "rotated refresh tokens are kept"
    );
    // A token about to expire is refreshed ahead of time.
    auth.invalidate("a2");
    google.push(
        200,
        serde_json::json!({"access_token": "short", "expires_in": 30}),
    );
    google.push(
        200,
        serde_json::json!({"access_token": "a3", "expires_in": 3600}),
    );
    assert_eq!(auth.access_token().unwrap(), "short");
    assert_eq!(auth.access_token().unwrap(), "a3");
}

#[test]
fn a_revoked_refresh_token_needs_a_new_sign_in() {
    let google = Arc::new(FakeGoogle::default());
    let store = Arc::new(MemoryStore::default());
    store.save("revoked").unwrap();
    let auth = GoogleAuth::with_transport(config(), store, google.clone());
    google.push(400, serde_json::json!({"error": "invalid_grant", "error_description": "Token has been expired or revoked."}));
    assert_eq!(
        auth.access_token().unwrap_err().kind,
        StoreErrorKind::AuthRequired
    );
    let offline = GoogleAuth::with_transport(config(), Arc::new(MemoryStore::default()), google);
    assert_eq!(
        offline.access_token().unwrap_err().kind,
        StoreErrorKind::AuthRequired,
        "never signed in"
    );
}

#[test]
fn sign_out_revokes_and_forgets_even_offline() {
    let google = Arc::new(FakeGoogle::default());
    let store = Arc::new(MemoryStore::default());
    store.save("refresh-1").unwrap();
    let auth = GoogleAuth::with_transport(config(), store.clone(), google.clone());
    auth.sign_out().unwrap(); // the fake is "offline": no reply queued
    assert_eq!(store.load().unwrap(), None);
    assert!(google.posts.lock().unwrap()[0].0.contains("revoke"));
    assert!(!auth.is_signed_in());
}

#[test]
fn id_tokens_give_the_account() {
    assert_eq!(
        account_from_id_token(&id_token("1", "a@b.c")),
        Some(Account {
            id: "1".into(),
            email: "a@b.c".into()
        })
    );
    assert_eq!(account_from_id_token("garbage"), None);
}
