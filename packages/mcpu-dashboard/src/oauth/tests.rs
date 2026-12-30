//! OAuth flow tests against a mock MCP server and authorization server on loopback.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};

use super::store::entry_key;
use super::*;
use crate::targets::tests::temp_dir;

#[derive(Clone, Debug)]
struct Seen {
    method: String,
    path: String,
    query: HashMap<String, String>,
    form: HashMap<String, String>,
    auth: Option<String>,
}

#[derive(Default)]
struct MockState {
    seen: Vec<Seen>,
    /// code -> (PKCE challenge, redirect_uri)
    codes: HashMap<String, (String, String)>,
    registrations: u32,
    issued: u32,
}

/// Options for the mock authorization server.
#[derive(Clone, Copy, Default)]
struct Opts {
    cimd: bool,
    /// The MCP server answers 401 with a `resource_metadata` hint.
    hint: bool,
    /// Registration returns a client secret.
    secret: bool,
    /// Delay before the token endpoint replies, so concurrent refreshes overlap.
    token_delay: Duration,
    /// The revocation endpoint refuses, as Atlassian's does for public clients.
    no_revoke: bool,
}

struct Mock {
    base: String,
    state: Arc<Mutex<MockState>>,
}

impl Mock {
    fn start(opts: Opts) -> Mock {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let state = Arc::new(Mutex::new(MockState::default()));
        let (b, st) = (base.clone(), state.clone());
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (b, st) = (b.clone(), st.clone());
                std::thread::spawn(move || serve(stream, &b, &st, opts));
            }
        });
        Mock { base, state }
    }

    fn url(&self) -> String {
        format!("{}/mcp", self.base)
    }

    fn seen(&self, path: &str) -> Vec<Seen> {
        self.state.lock().unwrap().seen.iter().filter(|s| s.path == path).cloned().collect()
    }
}

/// Method, target, lowercase headers, body.
type RawRequest = (String, String, HashMap<String, String>, Vec<u8>);

fn read_request(stream: &mut TcpStream) -> Option<RawRequest> {
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let mut parts = line.split_whitespace();
    let (method, target) = (parts.next()?.to_owned(), parts.next()?.to_owned());
    let mut headers = HashMap::new();
    loop {
        let mut h = String::new();
        reader.read_line(&mut h).ok()?;
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_owned());
        }
    }
    let len: usize = headers.get("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
    let mut body = vec![0; len];
    reader.read_exact(&mut body).ok()?;
    Some((method, target, headers, body))
}

fn reply(stream: &mut TcpStream, status: u16, extra: &[(&str, String)], body: &Value) {
    let body = if body.is_null() { String::new() } else { body.to_string() };
    let mut head = format!("HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n", body.len());
    for (k, v) in extra {
        head.push_str(&format!("{k}: {v}\r\n"));
    }
    let _ = stream.write_all(format!("{head}\r\n{body}").as_bytes());
}

fn serve(mut stream: TcpStream, base: &str, state: &Mutex<MockState>, opts: Opts) {
    let Some((method, target, headers, body)) = read_request(&mut stream) else { return };
    let url = url::Url::parse(&format!("http://x{target}")).unwrap();
    let path = url.path().to_owned();
    let query: HashMap<String, String> = url.query_pairs().into_owned().collect();
    let form: HashMap<String, String> = url::form_urlencoded::parse(&body).into_owned().collect();
    let mut st = state.lock().unwrap();
    st.seen.push(Seen { method: method.clone(), path: path.clone(), query: query.clone(), form: form.clone(), auth: headers.get("authorization").cloned() });
    let issuer = format!("{base}/auth");
    match (method.as_str(), path.as_str()) {
        ("POST", "/mcp") => {
            let challenge = if opts.hint {
                format!(r#"Bearer error="invalid_token", resource_metadata="{base}/custom-prm", scope="mcp:hinted""#)
            } else {
                "Bearer".to_owned()
            };
            reply(&mut stream, 401, &[("WWW-Authenticate", challenge)], &json!({ "error": "invalid_token" }));
        }
        ("GET", "/.well-known/oauth-protected-resource/mcp") | ("GET", "/custom-prm") => {
            reply(&mut stream, 200, &[], &json!({ "resource": format!("{base}/mcp"), "authorization_servers": [issuer], "scopes_supported": ["mcp:a", "mcp:b"] }))
        }
        // Path-aware RFC 8414 is missing; OpenID discovery (RFC 8414 style) answers.
        ("GET", "/.well-known/openid-configuration/auth") => reply(
            &mut stream,
            200,
            &[],
            &json!({
                "issuer": issuer,
                "authorization_endpoint": format!("{issuer}/authorize"),
                "token_endpoint": format!("{issuer}/token"),
                "registration_endpoint": format!("{issuer}/register"),
                "revocation_endpoint": format!("{issuer}/revoke"),
                "code_challenge_methods_supported": ["S256"],
                "token_endpoint_auth_methods_supported": ["client_secret_basic", "none"],
                "client_id_metadata_document_supported": opts.cimd,
            }),
        ),
        ("POST", "/auth/register") => {
            st.registrations += 1;
            let reg: Value = serde_json::from_slice(&body).unwrap();
            let mut out = json!({ "client_id": format!("dcr-{}", st.registrations), "client_id_issued_at": 1_767_225_600, "redirect_uris": reg["redirect_uris"] });
            if opts.secret {
                out["client_secret"] = "dcr-secret".into();
                out["token_endpoint_auth_method"] = "client_secret_basic".into();
            } else {
                out["token_endpoint_auth_method"] = "none".into();
            }
            reply(&mut stream, 201, &[], &out);
        }
        ("GET", "/auth/authorize") => {
            let code = format!("code-{}", st.codes.len() + 1);
            st.codes.insert(code.clone(), (query["code_challenge"].clone(), query["redirect_uri"].clone()));
            let location = format!("{}?code={code}&state={}", query["redirect_uri"], query["state"]);
            reply(&mut stream, 302, &[("Location", location)], &Value::Null);
        }
        ("POST", "/auth/token") => {
            st.issued += 1;
            let n = st.issued;
            let ok = match form["grant_type"].as_str() {
                "authorization_code" => st.codes.remove(&form["code"]).is_some_and(|(challenge, redirect)| {
                    pkce_challenge(&form["code_verifier"]) == challenge && redirect == form["redirect_uri"]
                }),
                "refresh_token" => form["refresh_token"].starts_with("refresh-"),
                _ => false,
            };
            // Let other requests in while this one waits.
            drop(st);
            std::thread::sleep(opts.token_delay);
            if ok {
                reply(&mut stream, 200, &[], &json!({ "access_token": format!("access-{n}"), "token_type": "Bearer", "expires_in": 3600, "refresh_token": format!("refresh-{n}") }));
            } else {
                reply(&mut stream, 400, &[], &json!({ "error": "invalid_grant", "error_description": "bad code or verifier" }));
            }
        }
        ("POST", "/auth/revoke") if opts.no_revoke => reply(&mut stream, 401, &[], &json!({ "error": "access_denied" })),
        ("POST", "/auth/revoke") => reply(&mut stream, 200, &[], &Value::Null),
        _ => reply(&mut stream, 404, &[], &json!({ "error": "not_found" })),
    }
}

/// A minimal GET that returns the status and the Location header.
fn raw_get(url: &str) -> (u16, Option<String>) {
    let u = url::Url::parse(url).unwrap();
    let mut s = TcpStream::connect((u.host_str().unwrap(), u.port().unwrap())).unwrap();
    let target = &url[u.origin().ascii_serialization().len()..];
    write!(s, "GET {target} HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").unwrap();
    let mut text = String::new();
    let _ = s.read_to_string(&mut text);
    let status = text.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    let location = text.lines().find_map(|l| l.strip_prefix("Location: ").map(str::to_owned));
    (status, location)
}

/// A browser that follows the authorize redirect to the callback, on its own thread.
fn fake_browser(callback_status: Arc<Mutex<Option<u16>>>) -> Opener {
    Box::new(move |url: &str| {
        let (url, out) = (url.to_owned(), callback_status.clone());
        std::thread::spawn(move || {
            let (_, location) = raw_get(&url);
            *out.lock().unwrap() = Some(raw_get(&location.expect("authorize redirects")).0);
        });
        Ok(())
    })
}

fn free_redirect() -> String {
    let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
    format!("http://127.0.0.1:{port}/callback")
}

struct Rig {
    oauth: OAuth,
    root: std::path::PathBuf,
    browser: Arc<Mutex<Option<u16>>>,
}

fn rig(name: &str) -> Rig {
    let root = temp_dir(name);
    let browser = Arc::new(Mutex::new(None));
    let mut oauth = OAuth::new(Store::new(&root));
    oauth.open = fake_browser(browser.clone());
    oauth.timeout = Duration::from_secs(10);
    oauth.default_redirect = free_redirect();
    Rig { oauth, root, browser }
}

fn req(mock: &Mock, oauth: Option<OAuthConfig>) -> LoginReq {
    LoginReq { server: "demo".into(), url: mock.url(), account: None, oauth }
}

fn login(r: &Rig, req: &LoginReq) -> Result<String, String> {
    let mut seen_url = String::new();
    r.oauth.login(req, &AtomicBool::new(false), &mut |u| seen_url = u.to_owned())?;
    Ok(seen_url)
}

#[test]
fn login_with_dynamic_registration_saves_tokens_and_reuses_the_client() {
    let mock = Mock::start(Opts { secret: true, ..Opts::default() });
    let r = rig("oauth-dcr");
    let rq = req(&mock, None);
    let auth_url = login(&r, &rq).unwrap();
    assert_eq!(*r.browser.lock().unwrap(), Some(200), "callback page shown");

    // Discovery: probe, path-aware RFC 9728, RFC 8414 miss, OpenID hit.
    assert_eq!(mock.seen("/mcp").len(), 1);
    assert_eq!(mock.seen("/.well-known/oauth-protected-resource/mcp").len(), 1);
    assert_eq!(mock.seen("/.well-known/oauth-authorization-server/auth").len(), 1);

    let authorize = &mock.seen("/auth/authorize")[0].query;
    assert!(auth_url.starts_with(&format!("{}/auth/authorize?", mock.base)));
    assert_eq!(authorize["response_type"], "code");
    assert_eq!(authorize["client_id"], "dcr-1");
    assert_eq!(authorize["code_challenge_method"], "S256");
    assert_eq!(authorize["code_challenge"].len(), 43);
    assert_eq!(authorize["resource"], mock.url());
    assert_eq!(authorize["scope"], "mcp:a mcp:b", "advertised scopes");
    assert_eq!(authorize["redirect_uri"], r.oauth.default_redirect);

    let token = &mock.seen("/auth/token")[0];
    assert_eq!(token.method, "POST");
    assert_eq!(token.form["grant_type"], "authorization_code");
    assert_eq!(token.form["resource"], mock.url());
    assert!(token.auth.as_deref().is_some_and(|a| a.starts_with("Basic ")), "client_secret_basic");
    assert!(!token.form.contains_key("client_secret"));

    let key = rq.key();
    let meta = r.oauth.store.list().unwrap().remove(&key).unwrap();
    assert!(meta.logged_in);
    assert_eq!(meta.issuer.as_deref(), Some(format!("{}/auth", mock.base).as_str()));
    assert_eq!((meta.client_id.as_deref(), meta.client_id_issued_at), (Some("dcr-1"), Some(1_767_225_600)));
    assert_eq!(meta.token_endpoint_auth_method.as_deref(), Some("client_secret_basic"));
    assert!(meta.tokens_expire_at.is_some());
    let secret = r.oauth.store.secret(&key).unwrap().unwrap();
    assert_eq!((secret.token("access_token"), secret.client_secret.as_deref()), (Some("access-1"), Some("dcr-secret")));

    // A second login reuses the saved registration.
    login(&r, &rq).unwrap();
    assert_eq!(mock.state.lock().unwrap().registrations, 1);

    // Refresh exchanges the refresh token and keeps the client.
    r.oauth.refresh(&rq).unwrap();
    let refresh = mock.seen("/auth/token").pop().unwrap();
    assert_eq!((refresh.form["grant_type"].as_str(), refresh.form["refresh_token"].as_str()), ("refresh_token", "refresh-2"));
    assert_eq!(refresh.form["resource"], mock.url());
    assert_eq!(r.oauth.store.secret(&key).unwrap().unwrap().token("access_token"), Some("access-3"));

    // Logout revokes both tokens, then clears the entry and the now-useless client ID.
    assert!(r.oauth.logout(&rq).unwrap(), "revoked");
    let revoked: Vec<String> = mock.seen("/auth/revoke").iter().map(|s| s.form["token_type_hint"].clone()).collect();
    assert_eq!(revoked, ["refresh_token", "access_token"]);
    assert!(r.oauth.store.secret(&key).unwrap().is_none());
    let meta = r.oauth.store.list().unwrap().remove(&key).unwrap();
    assert!(!meta.logged_in && meta.client_id.is_none() && meta.tokens_expire_at.is_none());
    assert!(meta.issuer.is_some(), "issuer kept");
    std::fs::remove_dir_all(&r.root).unwrap();
}

#[test]
fn logout_reports_a_login_the_server_did_not_revoke() {
    let mock = Mock::start(Opts { no_revoke: true, ..Opts::default() });
    let r = rig("oauth-no-revoke");
    let rq = req(&mock, None);
    login(&r, &rq).unwrap();
    assert!(!r.oauth.logout(&rq).unwrap());
    assert!(r.oauth.store.secret(&rq.key()).unwrap().is_none(), "cleared anyway");
    assert!(r.oauth.logout(&rq).unwrap(), "nothing left to revoke");
    std::fs::remove_dir_all(&r.root).unwrap();
}

#[test]
fn logout_clears_and_revokes_every_url_of_the_server() {
    let mock = Mock::start(Opts::default());
    let r = rig("oauth-logout-all");
    let old = req(&mock, None);
    login(&r, &old).unwrap();
    let other = Meta { server: "other".into(), server_url: mock.url(), ..Default::default() };
    r.oauth.store.save(&entry_key("other", &mock.url()), other, Secret::default()).unwrap();

    // The config now names another URL; the login under the old one must not survive.
    let now = LoginReq { url: format!("{}/v2/mcp", mock.base), ..old.clone() };
    r.oauth.logout(&now).unwrap();
    assert!(r.oauth.store.secret(&old.key()).unwrap().is_none(), "old URL's tokens cleared");
    let list = r.oauth.store.list().unwrap();
    assert!(!list[&old.key()].logged_in);
    assert!(list[&entry_key("other", &mock.url())].logged_in, "other servers keep theirs");
    let revoked: Vec<String> = mock.seen("/auth/revoke").iter().map(|s| s.form["token"].clone()).collect();
    assert_eq!(revoked, ["refresh-1", "access-1"], "with the entry's own client");
    std::fs::remove_dir_all(&r.root).unwrap();
}

#[test]
fn each_account_has_its_own_login_refresh_and_logout() {
    let mock = Mock::start(Opts::default());
    let r = rig("oauth-accounts");
    let default = req(&mock, None);
    let work = LoginReq { account: Some("work".into()), ..default.clone() };
    let work_old = LoginReq { url: format!("{}/old/mcp", mock.base), ..work.clone() };
    login(&r, &default).unwrap();
    login(&r, &work).unwrap();
    let copy = Meta { server_url: work_old.url.clone(), ..r.oauth.store.list().unwrap()[&work.key()].clone() };
    r.oauth.store.save(&work_old.key(), copy, r.oauth.store.secret(&work.key()).unwrap().unwrap()).unwrap();
    assert_eq!(work.key(), format!("{} work", default.key()));

    r.oauth.refresh(&work).unwrap();
    let token = |rq: &LoginReq| r.oauth.store.secret(&rq.key()).unwrap().and_then(|s| s.token("access_token").map(str::to_owned));
    assert_eq!((token(&default).as_deref(), token(&work).as_deref()), (Some("access-1"), Some("access-3")));
    let account = |rq: &LoginReq| r.oauth.store.list().unwrap()[&rq.key()].account.clone();
    assert_eq!((account(&default), account(&work).as_deref()), (None, Some("work")), "kept by a refresh");

    // Any URL, but only this account.
    r.oauth.logout(&work).unwrap();
    assert_eq!((token(&work), token(&work_old)), (None, None));
    assert_eq!(token(&default).as_deref(), Some("access-1"));
    assert_eq!(account(&work).as_deref(), Some("work"));

    login(&r, &work).unwrap();
    r.oauth.logout(&default).unwrap();
    assert_eq!(token(&default), None);
    assert!(token(&work).is_some(), "logging out the default account keeps the named one");
    std::fs::remove_dir_all(&r.root).unwrap();
}

#[test]
fn auto_refresh_reads_the_store_again_and_skips_a_refresh_already_done() {
    let mock = Mock::start(Opts::default());
    let r = rig("oauth-auto-refresh");
    let rq = req(&mock, None);
    login(&r, &rq).unwrap();
    let key = rq.key();
    let tokens = || mock.seen("/auth/token").len();
    let due_by = crate::format::now_ms() + 300_000;

    // Fresh tokens: nothing to do.
    let before = tokens();
    r.oauth.refresh_if_due(&rq, due_by).unwrap();
    assert_eq!(tokens(), before, "not due");

    // The CLI refreshed and rotated the refresh token; the saved login then expired.
    let meta = Meta { tokens_expire_at: Some(crate::format::iso(1_000)), ..r.oauth.store.list().unwrap().remove(&key).unwrap() };
    let mut secret = r.oauth.store.secret(&key).unwrap().unwrap();
    secret.tokens.insert("refresh_token".into(), "refresh-from-cli".into());
    r.oauth.store.save(&key, meta, secret).unwrap();
    r.oauth.refresh_if_due(&rq, due_by).unwrap();
    let sent = mock.seen("/auth/token").pop().unwrap();
    assert_eq!(sent.form["refresh_token"], "refresh-from-cli", "the latest token on disk");

    // Already refreshed: a second due check does not refresh again.
    let before = tokens();
    r.oauth.refresh_if_due(&rq, due_by).unwrap();
    assert_eq!(tokens(), before);
    std::fs::remove_dir_all(&r.root).unwrap();
}

/// Two processes refreshing at once must not both spend the same refresh token.
#[test]
fn concurrent_auto_refreshes_send_one_token_request() {
    let mock = Mock::start(Opts { token_delay: Duration::from_millis(500), ..Opts::default() });
    let r = rig("oauth-refresh-race");
    let rq = req(&mock, None);
    let meta = Meta {
        server: rq.server.clone(),
        server_url: rq.url.clone(),
        issuer: Some(format!("{}/auth", mock.base)),
        client_id: Some("app".into()),
        tokens_expire_at: Some(crate::format::iso(1_000)),
        ..Default::default()
    };
    let tokens = json!({ "access_token": "old", "refresh_token": "refresh-old" }).as_object().unwrap().clone();
    r.oauth.store.save(&rq.key(), meta, Secret { tokens, client_secret: None }).unwrap();

    let due_by = crate::format::now_ms() + 300_000;
    let start = std::sync::Barrier::new(2);
    std::thread::scope(|s| {
        for _ in 0..2 {
            s.spawn(|| {
                let oauth = OAuth::new(Store::new(&r.root));
                start.wait();
                oauth.refresh_if_due(&rq, due_by).unwrap();
            });
        }
    });
    let sent: Vec<String> = mock.seen("/auth/token").iter().map(|s| s.form["refresh_token"].clone()).collect();
    assert_eq!(sent, ["refresh-old"]);
    assert_eq!(r.oauth.store.secret(&rq.key()).unwrap().unwrap().token("refresh_token"), Some("refresh-1"));
    assert!(!r.oauth.store.refresh_lock_path(&rq.key()).exists());
    std::fs::remove_dir_all(&r.root).unwrap();
}

#[test]
fn hosted_client_id_when_the_server_supports_metadata_documents() {
    let mock = Mock::start(Opts { cimd: true, hint: true, ..Opts::default() });
    let r = rig("oauth-cimd");
    let rq = req(&mock, None);
    login(&r, &rq).unwrap();
    assert_eq!(mock.state.lock().unwrap().registrations, 0);
    assert!(mock.seen("/.well-known/oauth-protected-resource/mcp").is_empty(), "the 401 hint wins");
    assert_eq!(mock.seen("/custom-prm").len(), 1);
    let authorize = &mock.seen("/auth/authorize")[0].query;
    assert_eq!(authorize["client_id"], HOSTED_CLIENT_ID);
    assert_eq!(authorize["scope"], "mcp:hinted", "challenge scope wins");
    let token = &mock.seen("/auth/token")[0];
    assert_eq!(token.form["client_id"], HOSTED_CLIENT_ID);
    assert!(token.auth.is_none());
    let meta = r.oauth.store.list().unwrap().remove(&rq.key()).unwrap();
    assert_eq!((meta.client_id.as_deref(), meta.token_endpoint_auth_method.as_deref()), (Some(HOSTED_CLIENT_ID), Some("none")));
    std::fs::remove_dir_all(&r.root).unwrap();
}

#[test]
fn configured_client_wins_and_uses_its_redirect_and_scope() {
    let mock = Mock::start(Opts { cimd: true, ..Opts::default() });
    let r = rig("oauth-configured");
    let redirect = free_redirect();
    let cfg = OAuthConfig {
        client_id: "my-app".into(),
        client_secret: Some("s3".into()),
        scope: Some("custom".into()),
        redirect_uri: Some(redirect.clone()),
        token_endpoint_auth_method: Some("client_secret_post".into()),
    };
    login(&r, &req(&mock, Some(cfg))).unwrap();
    // client_secret_post is not in the server's list, so the SDK rule picks basic.
    let token = &mock.seen("/auth/token")[0];
    assert!(token.auth.as_deref().is_some_and(|a| a.starts_with("Basic ")));
    let authorize = &mock.seen("/auth/authorize")[0].query;
    assert_eq!((authorize["client_id"].as_str(), authorize["scope"].as_str()), ("my-app", "custom"));
    assert_eq!(authorize["redirect_uri"], redirect);
    std::fs::remove_dir_all(&r.root).unwrap();
}

#[test]
fn state_mismatch_and_cancel_fail_the_login() {
    let mock = Mock::start(Opts::default());
    let mut r = rig("oauth-state");
    // A browser that returns a forged state.
    r.oauth.open = Box::new(|url: &str| {
        let u = url::Url::parse(url).unwrap();
        let q: HashMap<String, String> = u.query_pairs().into_owned().collect();
        let cb = format!("{}?code=x&state=forged", q["redirect_uri"]);
        std::thread::spawn(move || raw_get(&cb));
        Ok(())
    });
    let err = login(&r, &req(&mock, None)).unwrap_err();
    assert!(err.contains("state mismatch"), "{err}");
    assert!(mock.seen("/auth/token").is_empty());

    r.oauth.open = Box::new(|_| Ok(()));
    let cancel = Arc::new(AtomicBool::new(false));
    let c = cancel.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        c.store(true, std::sync::atomic::Ordering::Relaxed);
    });
    let err = r.oauth.login(&req(&mock, None), &cancel, &mut |_| {}).unwrap_err();
    assert_eq!(err, "Login cancelled");
    assert!(r.oauth.store.list().unwrap().values().all(|m| !m.logged_in));
    std::fs::remove_dir_all(&r.root).unwrap();
}

#[test]
fn pkce_and_random_values() {
    // RFC 7636 appendix B.
    assert_eq!(pkce_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    let (a, b) = (random_token(32), random_token(32));
    assert_eq!(a.len(), 43);
    assert_ne!(a, b);
}

#[test]
fn discovery_urls_and_challenge_params() {
    let u = |s: &str| url::Url::parse(s).unwrap();
    assert_eq!(resource_metadata_urls(&u("https://a.com/mcp/")), ["https://a.com/.well-known/oauth-protected-resource/mcp", "https://a.com/.well-known/oauth-protected-resource"]);
    assert_eq!(resource_metadata_urls(&u("https://a.com")), ["https://a.com/.well-known/oauth-protected-resource"]);
    assert_eq!(as_metadata_urls(&u("https://a.com")), ["https://a.com/.well-known/oauth-authorization-server", "https://a.com/.well-known/openid-configuration"]);
    assert_eq!(
        as_metadata_urls(&u("https://a.com/tenant/")),
        [
            "https://a.com/.well-known/oauth-authorization-server/tenant",
            "https://a.com/.well-known/openid-configuration/tenant",
            "https://a.com/tenant/.well-known/openid-configuration"
        ]
    );
    let h = r#"Bearer error="invalid_token", resource_metadata="https://a/prm", scope="a b""#;
    assert_eq!(challenge_param(h, "resource_metadata").as_deref(), Some("https://a/prm"));
    assert_eq!(challenge_param(h, "scope").as_deref(), Some("a b"));
    assert_eq!(challenge_param("Bearer realm=x, scope=read", "scope").as_deref(), Some("read"));
    assert_eq!(challenge_param("Bearer myscope=\"x\"", "scope"), None);
    assert_eq!(resource("https://a.com/mcp#frag"), "https://a.com/mcp");
}

#[test]
fn auth_method_selection_matches_the_sdk() {
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    assert_eq!(select_auth_method(Some("client_secret_post"), true, &s(&["client_secret_post"])), "client_secret_post");
    assert_eq!(select_auth_method(Some("client_secret_post"), true, &s(&["client_secret_basic"])), "client_secret_basic");
    assert_eq!(select_auth_method(None, true, &[]), "client_secret_basic");
    assert_eq!(select_auth_method(None, false, &[]), "none");
    assert_eq!(select_auth_method(None, true, &s(&["none"])), "none");
    assert_eq!(select_auth_method(None, true, &s(&["private_key_jwt"])), "client_secret_post");
}
