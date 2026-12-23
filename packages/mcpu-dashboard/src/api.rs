//! The mcpu daemon REST API: response types, envelope parsing, and the [`Api`] trait the
//! views read through. [`HttpApi`] talks to a real daemon; `fixtures::FakeApi` feeds tests.

use std::collections::BTreeMap;
use std::time::Duration;

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::discovery::{self, DaemonFile};

#[derive(Clone, Debug, PartialEq)]
pub enum ApiError {
    /// The daemon has no such route: it predates this endpoint.
    NotAvailable,
    /// The daemon answered with its error envelope.
    Daemon { status: u16, code: String, message: String },
    /// The request never got a usable answer.
    Transport(String),
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ApiError::NotAvailable => f.write_str("not available on this daemon version"),
            ApiError::Daemon { status, code, message } => write!(f, "{message} ({code}, HTTP {status})"),
            ApiError::Transport(msg) => f.write_str(msg),
        }
    }
}

pub type ApiResult<T> = Result<T, ApiError>;

/// Unwraps `{ success, data, error }`. Express answers unknown routes with a non-JSON 404,
/// which means the daemon is older than the endpoint.
pub fn parse_envelope(status: u16, body: &[u8]) -> ApiResult<Value> {
    let Ok(json) = serde_json::from_slice::<Value>(body) else {
        return Err(if status == 404 {
            ApiError::NotAvailable
        } else {
            ApiError::Transport(format!("HTTP {status}: response is not JSON"))
        });
    };
    match json.get("success").and_then(Value::as_bool) {
        Some(true) => Ok(json.get("data").cloned().unwrap_or(Value::Null)),
        Some(false) => {
            let err = json.get("error");
            let field = |name: &str| err.and_then(|e| e.get(name)).and_then(Value::as_str).unwrap_or("").to_owned();
            Err(ApiError::Daemon { status, code: field("code"), message: field("message") })
        }
        None if status == 404 => Err(ApiError::NotAvailable),
        None => Err(ApiError::Transport(format!("HTTP {status}: missing response envelope"))),
    }
}

pub fn decode<T: DeserializeOwned>(data: Value) -> ApiResult<T> {
    serde_json::from_value(data).map_err(|e| ApiError::Transport(format!("unexpected response: {e}")))
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct DaemonStatus {
    pub pid: u32,
    pub port: u16,
    /// Seconds, as of the request.
    pub uptime: f64,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct ServerInfo {
    pub name: String,
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub url: Option<String>,
    #[serde(default)]
    pub command: Option<String>,
    #[serde(default)]
    pub args: Option<Vec<String>>,
    #[serde(default)]
    pub env: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub headers: Option<BTreeMap<String, String>>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AuthStatus {
    pub server: String,
    #[serde(default)]
    pub url: String,
    pub logged_in: bool,
    #[serde(default)]
    pub scope: Option<String>,
    #[serde(default)]
    pub expires_at: Option<String>,
    #[serde(default)]
    pub updated_at: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Connection {
    pub id: u64,
    pub server: String,
    pub status: String,
    /// Epoch milliseconds.
    pub connected_at: u64,
    pub last_used: u64,
    #[serde(default)]
    pub closed_at: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tool {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub input_schema: Value,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityEvent {
    pub seq: u64,
    /// Epoch milliseconds.
    pub ts: u64,
    #[serde(rename = "type")]
    pub kind: String,
    pub server: String,
    #[serde(default)]
    pub tool: Option<String>,
    #[serde(default)]
    pub connection_id: Option<u64>,
    #[serde(default)]
    pub duration_ms: Option<f64>,
    #[serde(default)]
    pub ok: Option<bool>,
    #[serde(default)]
    pub message: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityPage {
    pub events: Vec<ActivityEvent>,
    pub last_seq: u64,
}

/// Everything the dashboard asks of a daemon. Each call blocks, so callers run them off
/// the UI thread. `port` picks the daemon.
pub trait Api: Send + Sync {
    fn daemons(&self) -> Vec<DaemonFile>;
    fn daemon(&self, port: u16) -> ApiResult<DaemonStatus>;
    fn servers(&self, port: u16) -> ApiResult<Vec<ServerInfo>>;
    fn auth(&self, port: u16) -> ApiResult<Vec<AuthStatus>>;
    fn login(&self, port: u16, server: &str) -> ApiResult<()>;
    fn logout(&self, port: u16, server: &str) -> ApiResult<()>;
    fn connections(&self, port: u16) -> ApiResult<Vec<Connection>>;
    fn connect(&self, port: u16, server: &str) -> ApiResult<()>;
    fn disconnect(&self, port: u16, id: u64) -> ApiResult<()>;
    fn tools(&self, port: u16, server: &str) -> ApiResult<Vec<Tool>>;
    /// Returns the tool's MCP result.
    fn execute(&self, port: u16, server: &str, tool: &str, params: Value) -> ApiResult<Value>;
    /// `after: None` asks for the newest events.
    fn activity(&self, port: u16, after: Option<u64>) -> ApiResult<ActivityPage>;
}

/// Percent-encodes a path segment.
pub fn seg(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The real daemon over loopback HTTP.
pub struct HttpApi {
    client: rune_http::Client,
}

const SHORT: Duration = Duration::from_secs(10);
/// Tool calls and interactive OAuth logins can take minutes.
const LONG: Duration = Duration::from_secs(600);
const MAX_BODY: usize = 32 << 20;

impl HttpApi {
    pub fn new() -> Self {
        let config = rune_http::ClientConfig::new()
            .proxy(rune_http::ProxyConfig::None)
            .connect_timeout(Some(Duration::from_secs(2)))
            .timeout(None)
            .header_timeout(None)
            .user_agent("mcpu-dashboard");
        HttpApi { client: rune_http::Client::with_config(config) }
    }

    fn call(&self, method: rune_http::Method, port: u16, path: &str, body: Option<Value>, timeout: Duration) -> ApiResult<Value> {
        let url = format!("http://127.0.0.1:{port}{path}");
        let mut req = rune_http::Request::new(method, url).header("Accept", "application/json").timeout(timeout);
        if let Some(body) = body {
            req = req.header("Content-Type", "application/json").body(body.to_string().into_bytes());
        }
        let resp = self.client.send(&req).map_err(|e| ApiError::Transport(e.to_string()))?;
        let status = resp.status();
        let bytes = resp.read_to_end_limited(MAX_BODY).map_err(|e| ApiError::Transport(e.to_string()))?;
        parse_envelope(status, &bytes)
    }

    fn get<T: DeserializeOwned>(&self, port: u16, path: &str) -> ApiResult<T> {
        decode(self.call(rune_http::Method::Get, port, path, None, SHORT)?)
    }
}

impl Api for HttpApi {
    fn daemons(&self) -> Vec<DaemonFile> {
        discovery::discover(&discovery::data_dir(), discovery::pid_alive)
    }
    fn daemon(&self, port: u16) -> ApiResult<DaemonStatus> {
        self.get(port, "/api/daemon")
    }
    fn servers(&self, port: u16) -> ApiResult<Vec<ServerInfo>> {
        self.get(port, "/api/servers")
    }
    fn auth(&self, port: u16) -> ApiResult<Vec<AuthStatus>> {
        self.get(port, "/api/auth")
    }
    fn login(&self, port: u16, server: &str) -> ApiResult<()> {
        let path = format!("/api/auth/{}/_login", seg(server));
        self.call(rune_http::Method::Post, port, &path, None, LONG).map(drop)
    }
    fn logout(&self, port: u16, server: &str) -> ApiResult<()> {
        let path = format!("/api/auth/{}/_logout", seg(server));
        self.call(rune_http::Method::Post, port, &path, None, SHORT).map(drop)
    }
    fn connections(&self, port: u16) -> ApiResult<Vec<Connection>> {
        self.get(port, "/api/connections")
    }
    fn connect(&self, port: u16, server: &str) -> ApiResult<()> {
        let path = format!("/api/servers/{}/connections", seg(server));
        self.call(rune_http::Method::Post, port, &path, None, LONG).map(drop)
    }
    fn disconnect(&self, port: u16, id: u64) -> ApiResult<()> {
        self.call(rune_http::Method::Delete, port, &format!("/api/connections/{id}"), None, SHORT).map(drop)
    }
    fn tools(&self, port: u16, server: &str) -> ApiResult<Vec<Tool>> {
        self.get(port, &format!("/api/servers/{}/tools", seg(server)))
    }
    fn execute(&self, port: u16, server: &str, tool: &str, params: Value) -> ApiResult<Value> {
        let path = format!("/api/servers/{}/tools/{}/_execute", seg(server), seg(tool));
        let data = self.call(rune_http::Method::Post, port, &path, Some(serde_json::json!({ "params": params })), LONG)?;
        Ok(data.get("result").cloned().unwrap_or(data))
    }
    fn activity(&self, port: u16, after: Option<u64>) -> ApiResult<ActivityPage> {
        let path = match after {
            Some(seq) => format!("/api/activity?after={seq}&limit=500"),
            None => "/api/activity?limit=500".to_owned(),
        };
        self.get(port, &path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unwraps_success_envelope() {
        let body = br#"{"success":true,"data":[{"name":"a","type":"stdio","command":"x"}],"error":null,"meta":{"count":1}}"#;
        let servers: Vec<ServerInfo> = decode(parse_envelope(200, body).unwrap()).unwrap();
        assert_eq!(servers[0].name, "a");
        assert_eq!(servers[0].kind, "stdio");
    }

    #[test]
    fn surfaces_daemon_errors() {
        let body = br#"{"success":false,"data":null,"error":{"code":"NOT_CONNECTED","message":"Server 'x' is not connected"}}"#;
        let err = parse_envelope(503, body).unwrap_err();
        assert_eq!(err, ApiError::Daemon { status: 503, code: "NOT_CONNECTED".into(), message: "Server 'x' is not connected".into() });
        // A JSON 404 from a known route is a real error, not a missing endpoint.
        let body = br#"{"success":false,"data":null,"error":{"code":"SERVER_NOT_FOUND","message":"nope"}}"#;
        assert!(matches!(parse_envelope(404, body), Err(ApiError::Daemon { status: 404, .. })));
    }

    #[test]
    fn html_404_means_endpoint_not_available() {
        let body = b"<!DOCTYPE html><pre>Cannot GET /api/auth</pre>";
        assert_eq!(parse_envelope(404, body), Err(ApiError::NotAvailable));
        assert!(matches!(parse_envelope(500, body), Err(ApiError::Transport(_))));
    }

    #[test]
    fn decodes_activity_and_auth_shapes() {
        let page: ActivityPage = decode(serde_json::json!({
            "events": [{ "seq": 3, "ts": 1, "type": "call", "server": "s", "tool": "t", "durationMs": 12, "ok": true }],
            "lastSeq": 3
        }))
        .unwrap();
        assert_eq!(page.last_seq, 3);
        assert_eq!(page.events[0].duration_ms, Some(12.0));
        let auth: Vec<AuthStatus> = decode(serde_json::json!([
            { "server": "figma", "url": "https://x", "loggedIn": true, "expiresAt": "2026-12-24T00:00:00.000Z" }
        ]))
        .unwrap();
        assert!(auth[0].logged_in);
        assert_eq!(auth[0].scope, None);
    }

    #[test]
    fn encodes_path_segments() {
        assert_eq!(seg("my server/x"), "my%20server%2Fx");
        assert_eq!(seg("ok-name_1.2"), "ok-name_1.2");
    }
}
