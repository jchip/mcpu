//! Native OAuth for HTTP MCP servers, following the shared contract in
//! `notes/dashboard-plan.md`: RFC 9728 and RFC 8414 discovery, client selection, PKCE login
//! through a loopback callback, refresh, and RFC 7009 revocation on logout.

pub mod lock;
pub mod store;

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use url::Url;

use crate::config::OAuthConfig;
use crate::format::{iso, now_ms, parse_iso};
use crate::net::{Http, Resp};
use store::{Meta, Secret, Store, account_key, normalize_url};

pub const DEFAULT_REDIRECT_URI: &str = "http://127.0.0.1:47613/callback";
/// Hosted client ID metadata document; its redirect_uris list [`DEFAULT_REDIRECT_URI`].
pub const HOSTED_CLIENT_ID: &str = "https://mcpu.pages.dev/oauth/client.json";
pub const PROTOCOL_VERSION: &str = "2025-06-18";

/// One server to log in to, out of, or refresh.
#[derive(Clone, Debug, PartialEq)]
pub struct LoginReq {
    pub server: String,
    pub url: String,
    /// `None` is the default account.
    pub account: Option<String>,
    pub oauth: Option<OAuthConfig>,
}

impl LoginReq {
    pub fn key(&self) -> String {
        account_key(&self.server, &self.url, self.account.as_deref())
    }
}

/// What the dashboard asks of OAuth. Calls block; run them off the UI thread.
pub trait Auth: Send + Sync {
    /// Interactive login. `on_url` gets the authorization URL once the browser is opened.
    fn login(&self, req: &LoginReq, cancel: &AtomicBool, on_url: &mut dyn FnMut(&str)) -> Result<(), String>;
    fn refresh(&self, req: &LoginReq) -> Result<(), String>;
    /// Automatic refresh: refreshes only if the saved login, read again under the store
    /// lock, is still logged in and expires by `due_by_ms`.
    fn refresh_if_due(&self, req: &LoginReq, _due_by_ms: u64) -> Result<(), String> {
        self.refresh(req)
    }
    /// Revokes when the server supports it, then always clears the saved tokens.
    /// False when the server did not revoke a cleared login, so it may still be valid.
    fn logout(&self, req: &LoginReq) -> Result<bool, String>;
}

pub type Opener = Box<dyn Fn(&str) -> Result<(), String> + Send + Sync>;

/// Opens `url` in the default browser. `MCPU_DASHBOARD_BROWSER` names another program to run
/// with the URL as its only argument (used for headless checks).
pub fn open_browser(url: &str) -> Result<(), String> {
    use std::process::Command;
    let mut cmd = match std::env::var_os("MCPU_DASHBOARD_BROWSER").filter(|v| !v.is_empty()) {
        Some(program) => Command::new(program),
        None if cfg!(target_os = "macos") => Command::new("open"),
        None if cfg!(windows) => {
            let mut c = Command::new("cmd");
            c.args(["/C", "start", ""]);
            c
        }
        None => Command::new("xdg-open"),
    };
    cmd.arg(url).spawn().map(drop).map_err(|e| format!("Could not open the browser: {e}"))
}

/// Authorization server metadata, as far as the flow needs it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AsMeta {
    pub issuer: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub registration_endpoint: Option<String>,
    pub revocation_endpoint: Option<String>,
    pub scopes_supported: Vec<String>,
    pub token_auth_methods: Vec<String>,
    pub revocation_auth_methods: Vec<String>,
    pub cimd: bool,
}

fn strings(v: &Value, key: &str) -> Vec<String> {
    v.get(key).and_then(Value::as_array).map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_owned)).collect()).unwrap_or_default()
}

fn string(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_owned)
}

impl AsMeta {
    fn parse(v: &Value, issuer: &str) -> Option<AsMeta> {
        Some(AsMeta {
            issuer: string(v, "issuer").unwrap_or_else(|| issuer.to_owned()),
            authorization_endpoint: string(v, "authorization_endpoint")?,
            token_endpoint: string(v, "token_endpoint")?,
            registration_endpoint: string(v, "registration_endpoint"),
            revocation_endpoint: string(v, "revocation_endpoint"),
            scopes_supported: strings(v, "scopes_supported"),
            token_auth_methods: strings(v, "token_endpoint_auth_methods_supported"),
            revocation_auth_methods: strings(v, "revocation_endpoint_auth_methods_supported"),
            cimd: v.get("client_id_metadata_document_supported") == Some(&Value::Bool(true)),
        })
    }

    /// Endpoints a pre-discovery server is assumed to have, at the issuer's origin.
    fn legacy(issuer: &Url) -> AsMeta {
        let at = |p: &str| issuer.join(p).map(String::from).unwrap_or_default();
        AsMeta {
            issuer: origin(issuer),
            authorization_endpoint: at("/authorize"),
            token_endpoint: at("/token"),
            registration_endpoint: Some(at("/register")),
            ..AsMeta::default()
        }
    }
}

/// What discovery found for a server.
#[derive(Clone, Debug, PartialEq)]
pub struct Discovered {
    pub issuer: String,
    pub meta: AsMeta,
    /// Scopes the server advertises: the 401 challenge's, else its resource metadata's.
    pub scope: Option<String>,
}

fn origin(u: &Url) -> String {
    u.origin().ascii_serialization()
}

fn trim_slash(path: &str) -> &str {
    path.strip_suffix('/').unwrap_or(path)
}

/// RFC 9728 locations: path-aware first, then the root.
pub fn resource_metadata_urls(server: &Url) -> Vec<String> {
    let base = format!("{}/.well-known/oauth-protected-resource", origin(server));
    let query = server.query().map(|q| format!("?{q}")).unwrap_or_default();
    let path = trim_slash(server.path());
    if path.is_empty() { vec![base] } else { vec![format!("{base}{path}{query}"), base] }
}

/// RFC 8414 and OpenID discovery locations for an issuer, in the SDK's order.
pub fn as_metadata_urls(issuer: &Url) -> Vec<String> {
    let o = origin(issuer);
    let path = trim_slash(issuer.path());
    if path.is_empty() {
        return vec![format!("{o}/.well-known/oauth-authorization-server"), format!("{o}/.well-known/openid-configuration")];
    }
    vec![
        format!("{o}/.well-known/oauth-authorization-server{path}"),
        format!("{o}/.well-known/openid-configuration{path}"),
        format!("{o}{path}/.well-known/openid-configuration"),
    ]
}

/// A parameter of a `WWW-Authenticate` challenge, quoted or not.
pub fn challenge_param(header: &str, name: &str) -> Option<String> {
    let mut rest = header;
    while let Some(i) = rest.find(name) {
        let before = rest[..i].chars().next_back();
        let after = &rest[i + name.len()..];
        rest = after;
        if before.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_') {
            continue;
        }
        let Some(value) = after.trim_start().strip_prefix('=') else { continue };
        let value = value.trim_start();
        return Some(match value.strip_prefix('"') {
            Some(q) => q.split('"').next().unwrap_or("").to_owned(),
            None => value.split([',', ' ']).next().unwrap_or("").to_owned(),
        });
    }
    None
}

fn fetch_json(http: &Http, url: &str) -> Option<Value> {
    let resp = http.send(rune_http::Method::Get, url, &[("Accept", "application/json".into()), ("MCP-Protocol-Version", PROTOCOL_VERSION.into())], None).ok()?;
    resp.ok().then(|| resp.json()).flatten().filter(Value::is_object)
}

/// Finds the authorization server metadata for an issuer, or assumes the legacy endpoints.
pub fn discover_as(http: &Http, issuer: &str) -> Result<AsMeta, String> {
    let url = Url::parse(issuer).map_err(|e| format!("Bad issuer URL {issuer}: {e}"))?;
    let found = as_metadata_urls(&url).iter().find_map(|u| fetch_json(http, u).and_then(|v| AsMeta::parse(&v, issuer)));
    Ok(found.unwrap_or_else(|| AsMeta::legacy(&url)))
}

/// RFC 9728 then RFC 8414 discovery for an MCP server URL. An unauthenticated probe of the
/// server supplies the `resource_metadata` and `scope` hints from a 401 challenge.
pub fn discover(http: &Http, server_url: &str) -> Result<Discovered, String> {
    let server = Url::parse(server_url).map_err(|e| format!("Bad server URL {server_url}: {e}"))?;
    let probe = json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
        "protocolVersion": PROTOCOL_VERSION, "capabilities": {}, "clientInfo": { "name": "mcpu-dashboard", "version": env!("CARGO_PKG_VERSION") }
    }});
    let headers = [("Content-Type", "application/json".to_owned()), ("Accept", "application/json, text/event-stream".to_owned())];
    let resp = http.send(rune_http::Method::Post, server.as_str(), &headers, Some(probe.to_string().into_bytes()))?;
    let challenge = resp.www_authenticate.filter(|_| resp.status == 401).unwrap_or_default();
    let hint = challenge_param(&challenge, "resource_metadata");
    let prm = match &hint {
        Some(u) => fetch_json(http, u),
        None => resource_metadata_urls(&server).iter().find_map(|u| fetch_json(http, u)),
    };
    let issuer = prm
        .as_ref()
        .and_then(|p| p.get("authorization_servers")?.as_array()?.first()?.as_str().map(str::to_owned))
        .unwrap_or_else(|| origin(&server));
    let meta = discover_as(http, &issuer)?;
    let prm_scopes = prm.as_ref().map(|p| strings(p, "scopes_supported").join(" ")).filter(|s| !s.is_empty());
    let scope = challenge_param(&challenge, "scope").filter(|s| !s.is_empty()).or(prm_scopes);
    Ok(Discovered { issuer, meta, scope })
}

/// The `resource` parameter: the server URL without its fragment.
pub fn resource(server_url: &str) -> String {
    match Url::parse(server_url) {
        Ok(mut u) => {
            u.set_fragment(None);
            u.to_string()
        }
        Err(_) => server_url.to_owned(),
    }
}

pub fn random_token(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    getrandom::fill(&mut buf).expect("system random source");
    URL_SAFE_NO_PAD.encode(buf)
}

/// PKCE S256: `BASE64URL(SHA256(verifier))`.
pub fn pkce_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// An OAuth client: its ID, optional secret, and how it authenticates at the token endpoint.
#[derive(Clone, Debug, PartialEq)]
pub struct Client {
    pub id: String,
    pub secret: Option<String>,
    pub method: String,
    pub issued_at: Option<u64>,
}

/// The SDK's `selectClientAuthMethod`.
pub fn select_auth_method(preferred: Option<&str>, has_secret: bool, supported: &[String]) -> String {
    let has = |m: &str| supported.iter().any(|s| s == m);
    if let Some(p) = preferred.filter(|p| ["client_secret_basic", "client_secret_post", "none"].contains(p) && (supported.is_empty() || has(p))) {
        return p.to_owned();
    }
    let pick = if supported.is_empty() {
        if has_secret { "client_secret_basic" } else { "none" }
    } else if has_secret && has("client_secret_basic") {
        "client_secret_basic"
    } else if has_secret && has("client_secret_post") {
        "client_secret_post"
    } else if has("none") {
        "none"
    } else if has_secret {
        "client_secret_post"
    } else {
        "none"
    };
    pick.to_owned()
}

/// Adds client authentication to a token or revocation request; returns a Basic header if used.
fn client_auth(client: &Client, method: &str, fields: &mut Vec<(&'static str, String)>) -> Option<String> {
    match (method, &client.secret) {
        ("client_secret_basic", Some(secret)) => Some(format!("Basic {}", STANDARD.encode(format!("{}:{secret}", client.id)))),
        (m, secret) => {
            fields.push(("client_id", client.id.clone()));
            if let ("client_secret_post", Some(s)) = (m, secret) {
                fields.push(("client_secret", s.clone()));
            }
            None
        }
    }
}

fn post_form(http: &Http, url: &str, client: &Client, supported: &[String], mut fields: Vec<(&'static str, String)>) -> Result<Resp, String> {
    let method = select_auth_method(Some(&client.method), client.secret.is_some(), supported);
    let basic = client_auth(client, &method, &mut fields);
    let pairs: Vec<(&str, &str)> = fields.iter().map(|(k, v)| (*k, v.as_str())).collect();
    http.post_form(url, &pairs, basic)
}

/// Token response to stored tokens, and their absolute expiry.
fn tokens_from(resp: &Resp) -> Result<(Map<String, Value>, Option<String>), String> {
    if !resp.ok() {
        return Err(format!("Token request failed: {}", resp.error()));
    }
    let Some(Value::Object(tokens)) = resp.json() else {
        return Err("Token response is not JSON".into());
    };
    if tokens.get("access_token").and_then(Value::as_str).is_none() {
        return Err("Token response has no access_token".into());
    }
    let expires_in = tokens.get("expires_in").and_then(|v| v.as_f64().or_else(|| v.as_str()?.parse().ok()));
    let expire_at = expires_in.map(|s| iso(now_ms() + (s * 1000.0) as u64));
    Ok((tokens, expire_at))
}

/// The loopback listener the authorization server redirects back to.
pub struct Callback {
    listener: TcpListener,
    path: String,
}

impl Callback {
    /// Binds the redirect URI's host and port. Only loopback redirects are allowed.
    pub fn bind(redirect_uri: &str) -> Result<Callback, String> {
        let url = Url::parse(redirect_uri).map_err(|e| format!("Bad redirectUri {redirect_uri}: {e}"))?;
        let host = match url.host_str() {
            Some("localhost" | "127.0.0.1") => "127.0.0.1",
            Some("[::1]") => "::1",
            _ => return Err(format!("redirectUri must be a loopback http URL: {redirect_uri}")),
        };
        let port = url.port_or_known_default().unwrap_or(80);
        let listener = TcpListener::bind((host, port)).map_err(|e| format!("Could not listen on {host}:{port} for the OAuth callback: {e}"))?;
        listener.set_nonblocking(true).map_err(|e| e.to_string())?;
        Ok(Callback { listener, path: url.path().to_owned() })
    }

    /// Waits for the redirect and returns the code. Checks `state`; stops on cancel or timeout.
    pub fn wait(&self, state: &str, cancel: &AtomicBool, timeout: Duration) -> Result<String, String> {
        let deadline = Instant::now() + timeout;
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err("Login cancelled".into());
            }
            if Instant::now() >= deadline {
                return Err("Login timed out waiting for the browser".into());
            }
            match self.listener.accept() {
                Ok((stream, _)) => {
                    if let Some(result) = self.handle(stream, state) {
                        return result;
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => std::thread::sleep(Duration::from_millis(50)),
                Err(e) => return Err(e.to_string()),
            }
        }
    }

    /// `None` for requests that are not the callback (favicon and the like).
    fn handle(&self, mut stream: TcpStream, state: &str) -> Option<Result<String, String>> {
        let _ = stream.set_nonblocking(false);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
        let mut buf = Vec::new();
        let mut chunk = [0u8; 2048];
        while !buf.windows(4).any(|w| w == b"\r\n\r\n") && buf.len() < 16 * 1024 {
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
        }
        let head = String::from_utf8_lossy(&buf);
        let target = head.lines().next().and_then(|l| l.split(' ').nth(1)).unwrap_or("");
        let url = Url::parse(&format!("http://localhost{target}")).ok();
        let Some(url) = url.filter(|u| u.path() == self.path) else {
            respond(&mut stream, 404, "Not found");
            return None;
        };
        let q: std::collections::HashMap<String, String> = url.query_pairs().into_owned().collect();
        let result = if let Some(err) = q.get("error") {
            let desc = q.get("error_description").map(|d| format!(": {d}")).unwrap_or_default();
            Err(format!("Authorization failed: {err}{desc}"))
        } else if q.get("state").map(String::as_str) != Some(state) {
            Err("Authorization failed: state mismatch".into())
        } else {
            q.get("code").cloned().ok_or_else(|| "Authorization failed: no code in callback".to_owned())
        };
        match &result {
            Ok(_) => respond(&mut stream, 200, "Authorization complete. You can close this tab."),
            Err(e) => respond(&mut stream, 400, e),
        }
        Some(result)
    }
}

fn respond(stream: &mut TcpStream, status: u16, message: &str) {
    let body = format!("<!doctype html><html><body><h1>{}</h1></body></html>", message.replace('<', "&lt;"));
    let reason = match status {
        200 => "OK",
        404 => "Not Found",
        _ => "Bad Request",
    };
    let _ = write!(stream, "HTTP/1.1 {status} {reason}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
}

/// The real OAuth implementation over files and the network.
pub struct OAuth {
    pub http: Http,
    pub store: Store,
    pub open: Opener,
    pub timeout: Duration,
    /// [`DEFAULT_REDIRECT_URI`]; tests move it to a free port.
    pub default_redirect: String,
}

impl OAuth {
    pub fn new(store: Store) -> OAuth {
        OAuth { http: Http::new(), store, open: Box::new(open_browser), timeout: Duration::from_secs(300), default_redirect: DEFAULT_REDIRECT_URI.into() }
    }

    /// Configured client > hosted client ID document > saved registration > new registration.
    fn client(&self, req: &LoginReq, d: &Discovered, redirect: &str, scope: Option<&str>) -> Result<Client, String> {
        if let Some(cfg) = &req.oauth {
            let method = select_auth_method(cfg.token_endpoint_auth_method.as_deref(), cfg.client_secret.is_some(), &d.meta.token_auth_methods);
            return Ok(Client { id: cfg.client_id.clone(), secret: cfg.client_secret.clone(), method, issued_at: None });
        }
        // The hosted document lists only the default redirect.
        if d.meta.cimd && redirect == self.default_redirect {
            return Ok(Client { id: HOSTED_CLIENT_ID.into(), secret: None, method: "none".into(), issued_at: None });
        }
        if let Some(saved) = self.saved_client(&req.key(), &d.issuer, redirect)? {
            return Ok(saved);
        }
        let endpoint = d.meta.registration_endpoint.as_deref().ok_or("The server does not support dynamic client registration. Set oauth.clientId in the config.")?;
        let mut body = json!({
            "client_name": format!("mcpu-{}", req.server),
            "redirect_uris": [redirect],
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
        });
        if let Some(s) = scope {
            body["scope"] = s.into();
        }
        let resp = self.http.post_json(endpoint, &body)?;
        if !resp.ok() {
            return Err(format!("Client registration failed: {}", resp.error()));
        }
        let info = resp.json().unwrap_or_default();
        let id = string(&info, "client_id").ok_or("Client registration returned no client_id")?;
        let secret = string(&info, "client_secret");
        let method = select_auth_method(info.get("token_endpoint_auth_method").and_then(Value::as_str), secret.is_some(), &d.meta.token_auth_methods);
        Ok(Client { id, secret, method, issued_at: info.get("client_id_issued_at").and_then(Value::as_u64) })
    }

    /// A registration saved for this issuer and redirect: this entry's first, then any other's.
    /// One that needs a secret is reused only while its secret is still stored.
    fn saved_client(&self, key: &str, issuer: &str, redirect: &str) -> Result<Option<Client>, String> {
        let list = self.store.list()?;
        let own = list.get_key_value(key);
        for (k, m) in own.into_iter().chain(list.iter().filter(|(k, _)| *k != key)) {
            let Some(id) = m.client_id.as_ref().filter(|id| *id != HOSTED_CLIENT_ID) else { continue };
            if m.issuer.as_deref() != Some(issuer) || m.redirect_uri.as_deref() != Some(redirect) {
                continue;
            }
            let method = m.token_endpoint_auth_method.clone().unwrap_or_else(|| "none".into());
            let secret = if method == "none" { None } else { self.store.secret(k).ok().flatten().and_then(|s| s.client_secret) };
            if method != "none" && secret.is_none() {
                continue;
            }
            return Ok(Some(Client { id: id.clone(), secret, method, issued_at: m.client_id_issued_at }));
        }
        Ok(None)
    }

    /// Saves granted tokens. `meta` brings the issuer, redirect and scope; the rest is filled here.
    fn save(&self, req: &LoginReq, client: &Client, meta: Meta, (tokens, expire_at): (Map<String, Value>, Option<String>)) -> Result<(), String> {
        let meta = Meta {
            server: req.server.clone(),
            server_url: normalize_url(&req.url),
            account: req.account.clone(),
            client_id: Some(client.id.clone()),
            client_id_issued_at: client.issued_at,
            token_endpoint_auth_method: Some(client.method.clone()),
            tokens_expire_at: expire_at,
            ..meta
        };
        self.store.save(&req.key(), meta, Secret { tokens, client_secret: client.secret.clone() })
    }

    /// The saved client for refresh and revocation: the configured one wins.
    fn known_client(&self, req: &LoginReq, meta: Option<&Meta>, secret: Option<&Secret>) -> Option<Client> {
        if let Some(cfg) = &req.oauth {
            let method = cfg.token_endpoint_auth_method.clone().unwrap_or_else(|| if cfg.client_secret.is_some() { "client_secret_basic" } else { "none" }.into());
            return Some(Client { id: cfg.client_id.clone(), secret: cfg.client_secret.clone(), method, issued_at: None });
        }
        let m = meta?;
        Some(Client {
            id: m.client_id.clone()?,
            secret: secret.and_then(|s| s.client_secret.clone()),
            method: m.token_endpoint_auth_method.clone().unwrap_or_else(|| "none".into()),
            issued_at: m.client_id_issued_at,
        })
    }

    /// Exchanges the entry's refresh token for new tokens and saves them.
    fn refresh_entry(&self, req: &LoginReq, meta: Option<Meta>, secret: Option<Secret>) -> Result<(), String> {
        let refresh_token = secret.as_ref().and_then(|s| s.token("refresh_token")).ok_or("No refresh token saved. Log in again.")?.to_owned();
        let client = self.known_client(req, meta.as_ref(), secret.as_ref()).ok_or("No saved client. Log in again.")?;
        let as_meta = self.as_for(req, meta.as_ref())?;
        let fields = vec![("grant_type", "refresh_token".to_owned()), ("refresh_token", refresh_token.clone()), ("resource", resource(&req.url))];
        let resp = post_form(&self.http, &as_meta.token_endpoint, &client, &as_meta.token_auth_methods, fields)?;
        let (mut tokens, expire_at) = tokens_from(&resp)?;
        // Servers may omit the refresh token when it does not rotate.
        tokens.entry("refresh_token").or_insert(refresh_token.into());
        let next = Meta {
            issuer: meta.as_ref().and_then(|m| m.issuer.clone()).or(Some(as_meta.issuer)),
            redirect_uri: meta.as_ref().and_then(|m| m.redirect_uri.clone()).or_else(|| Some(self.default_redirect.clone())),
            scope: meta.and_then(|m| m.scope),
            ..Meta::default()
        };
        self.save(req, &client, next, (tokens, expire_at))
    }

    /// Revokes an entry's tokens (RFC 7009) when the server supports it. Best effort.
    /// True when the server accepted a token, or there was none to revoke.
    fn revoke(&self, req: &LoginReq, key: &str, meta: Option<&Meta>) -> bool {
        let Ok(Some(secret)) = self.store.secret(key) else { return true };
        let mut revoked = secret.token("refresh_token").is_none() && secret.token("access_token").is_none();
        if let Some(client) = self.known_client(req, meta, Some(&secret))
            && let Ok(as_meta) = self.as_for(req, meta)
            && let Some(endpoint) = &as_meta.revocation_endpoint
        {
            let supported = if as_meta.revocation_auth_methods.is_empty() { &as_meta.token_auth_methods } else { &as_meta.revocation_auth_methods };
            for hint in ["refresh_token", "access_token"] {
                if let Some(token) = secret.token(hint) {
                    let fields = vec![("token", token.to_owned()), ("token_type_hint", hint.to_owned())];
                    revoked |= post_form(&self.http, endpoint, &client, supported, fields).is_ok_and(|r| r.ok());
                }
            }
        }
        revoked
    }

    fn as_for(&self, req: &LoginReq, meta: Option<&Meta>) -> Result<AsMeta, String> {
        match meta.and_then(|m| m.issuer.as_deref()) {
            Some(issuer) => discover_as(&self.http, issuer),
            None => Ok(discover(&self.http, &req.url)?.meta),
        }
    }
}

impl Auth for OAuth {
    fn login(&self, req: &LoginReq, cancel: &AtomicBool, on_url: &mut dyn FnMut(&str)) -> Result<(), String> {
        let d = discover(&self.http, &req.url)?;
        let cfg = req.oauth.as_ref();
        let redirect = cfg.and_then(|c| c.redirect_uri.clone()).unwrap_or_else(|| self.default_redirect.clone());
        // Listen before anything can redirect to us.
        let callback = Callback::bind(&redirect)?;
        let scope = cfg.and_then(|c| c.scope.clone()).or_else(|| d.scope.clone());
        let client = self.client(req, &d, &redirect, scope.as_deref())?;
        if cancel.load(Ordering::Relaxed) {
            return Err("Login cancelled".into());
        }

        let verifier = random_token(32);
        let state = random_token(16);
        let resource = resource(&req.url);
        let mut auth_url = Url::parse(&d.meta.authorization_endpoint).map_err(|e| format!("Bad authorization_endpoint: {e}"))?;
        {
            let mut q = auth_url.query_pairs_mut();
            q.append_pair("response_type", "code")
                .append_pair("client_id", &client.id)
                .append_pair("code_challenge", &pkce_challenge(&verifier))
                .append_pair("code_challenge_method", "S256")
                .append_pair("redirect_uri", &redirect)
                .append_pair("state", &state);
            if let Some(s) = &scope {
                q.append_pair("scope", s);
            }
            q.append_pair("resource", &resource);
        }
        (self.open)(auth_url.as_str())?;
        on_url(auth_url.as_str());
        let code = callback.wait(&state, cancel, self.timeout)?;

        let fields = vec![
            ("grant_type", "authorization_code".to_owned()),
            ("code", code),
            ("code_verifier", verifier),
            ("redirect_uri", redirect.clone()),
            ("resource", resource),
        ];
        let resp = post_form(&self.http, &d.meta.token_endpoint, &client, &d.meta.token_auth_methods, fields)?;
        let meta = Meta { issuer: Some(d.issuer), redirect_uri: Some(redirect), scope, ..Meta::default() };
        let tokens = tokens_from(&resp)?;
        // An older refresh still in flight must not overwrite this login.
        let _lock = self.store.lock_refresh(&req.key())?;
        self.save(req, &client, meta, tokens)
    }

    fn refresh(&self, req: &LoginReq) -> Result<(), String> {
        let _lock = self.store.lock_refresh(&req.key())?;
        let (meta, secret) = self.store.entry(&req.key())?;
        self.refresh_entry(req, meta, secret)
    }

    /// Reads the entry fresh: the CLI may have refreshed and rotated the refresh token.
    fn refresh_if_due(&self, req: &LoginReq, due_by_ms: u64) -> Result<(), String> {
        let _lock = self.store.lock_refresh(&req.key())?;
        let (meta, secret) = self.store.entry(&req.key())?;
        let expires = meta.as_ref().filter(|m| m.logged_in).and_then(|m| m.tokens_expire_at.as_deref()).and_then(parse_iso);
        match expires {
            Some(t) if t <= due_by_ms => self.refresh_entry(req, meta, secret),
            // Logged out, or refreshed by someone else.
            _ => Ok(()),
        }
    }

    /// Clears every entry with the server's name and the same account, whatever its URL, so a
    /// login saved before a URL change is not left behind (the store contract, as in the CLI).
    fn logout(&self, req: &LoginReq) -> Result<bool, String> {
        let mut list = self.store.list()?;
        let mut entries = vec![(req.key(), req.clone(), list.remove(&req.key()))];
        for (key, meta) in list.into_iter().filter(|(_, m)| m.server == req.server && m.account == req.account) {
            // Revoked with the entry's own client, as the CLI does.
            let other = LoginReq { server: req.server.clone(), url: meta.server_url.clone(), account: meta.account.clone(), oauth: None };
            entries.push((key, other, Some(meta)));
        }
        let mut revoked = true;
        for (key, req, meta) in entries {
            // A refresh in flight must not restore the login after it is cleared.
            let _lock = self.store.lock_refresh(&key)?;
            revoked &= self.revoke(&req, &key, meta.as_ref());
            self.store.clear(&key)?;
        }
        Ok(revoked)
    }
}

#[cfg(test)]
mod tests;
