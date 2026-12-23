//! Finds out, without credentials, whether an HTTP MCP server needs an OAuth login.
//! Probes never send stored tokens or configured headers.

use std::time::Duration;

use rune_http::Method;
use serde_json::{Value, json};
use url::Url;

use crate::net::Http;
use crate::oauth::{PROTOCOL_VERSION, challenge_param, resource_metadata_urls};

#[derive(Clone, Debug, PartialEq)]
pub enum Probe {
    /// OAuth was found, or the answer was unclear: offer a login.
    /// `metadata` is the resource metadata URL when known.
    Login { metadata: Option<String> },
    /// The server answered `initialize` without credentials.
    Open,
    /// The server could not be reached.
    Unreachable(String),
}

/// Blocking; run it off the UI thread. Tests and scenes swap in a fake.
pub trait Prober: Send + Sync {
    fn probe(&self, url: &str) -> Probe;
}

pub struct HttpProber(Http);

impl HttpProber {
    pub fn new() -> HttpProber {
        HttpProber(Http::with_timeouts(Duration::from_secs(3), Duration::from_secs(5)))
    }
}

impl Prober for HttpProber {
    fn probe(&self, url: &str) -> Probe {
        probe(&self.0, url)
    }
}

/// RFC 9728 metadata names a resource or its authorization servers.
fn is_resource_metadata(v: &Value) -> bool {
    v.get("resource").is_some_and(Value::is_string) || v.get("authorization_servers").is_some_and(Value::is_array)
}

/// Resource metadata first (path-aware, then root), else an unauthenticated `initialize`.
pub fn probe(http: &Http, server_url: &str) -> Probe {
    let server = match Url::parse(server_url) {
        Ok(u) => u,
        Err(e) => return Probe::Unreachable(format!("Bad URL {server_url}: {e}")),
    };
    for u in resource_metadata_urls(&server) {
        match http.send(Method::Get, &u, &[("Accept", "application/json".into())], None) {
            Err(e) => return Probe::Unreachable(e),
            Ok(r) if r.ok() && r.json().is_some_and(|v| is_resource_metadata(&v)) => return Probe::Login { metadata: Some(u) },
            Ok(_) => {}
        }
    }
    let init = json!({ "jsonrpc": "2.0", "id": 0, "method": "initialize", "params": {
        "protocolVersion": PROTOCOL_VERSION, "capabilities": {}, "clientInfo": { "name": "mcpu-dashboard", "version": env!("CARGO_PKG_VERSION") }
    }});
    let headers = [
        ("Content-Type", "application/json".to_owned()),
        ("Accept", "application/json, text/event-stream".to_owned()),
        ("MCP-Protocol-Version", PROTOCOL_VERSION.to_owned()),
    ];
    // The body may be an event stream that stays open, so only the status is read.
    match http.send_head(Method::Post, server.as_str(), &headers, Some(init.to_string().into_bytes())) {
        Err(e) => Probe::Unreachable(e),
        Ok(r) if r.ok() => Probe::Open,
        Ok(r) if r.status == 401 => Probe::Login { metadata: r.www_authenticate.as_deref().and_then(|h| challenge_param(h, "resource_metadata")) },
        Ok(_) => Probe::Login { metadata: None },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{Arc, Mutex};

    /// Method, path and lowercase headers of one request.
    type Request = (String, String, Vec<(String, String)>);
    type Seen = Arc<Mutex<Vec<Request>>>;
    /// Status, extra headers and body for a method and path.
    type Route = fn(&str, &str) -> (u16, Vec<(&'static str, String)>, String);

    /// A loopback server; `route(method, path)` gives the status, extra headers and body.
    fn mock(route: Route) -> (String, Seen) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let seen: Seen = Arc::default();
        let log = seen.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let log = log.clone();
                std::thread::spawn(move || serve(stream, route, &log));
            }
        });
        (base, seen)
    }

    fn serve(mut stream: TcpStream, route: Route, seen: &Mutex<Vec<Request>>) {
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let mut parts = line.split_whitespace();
        let (method, path) = (parts.next().unwrap_or("").to_owned(), parts.next().unwrap_or("").to_owned());
        let mut headers = Vec::new();
        loop {
            let mut h = String::new();
            reader.read_line(&mut h).unwrap();
            let Some((k, v)) = h.trim_end().split_once(':') else { break };
            headers.push((k.trim().to_ascii_lowercase(), v.trim().to_owned()));
        }
        let len = headers.iter().find(|(k, _)| k == "content-length").and_then(|(_, v)| v.parse().ok()).unwrap_or(0);
        let mut body = vec![0; len];
        reader.read_exact(&mut body).unwrap();
        seen.lock().unwrap().push((method.clone(), path.clone(), headers));
        let (status, extra, body) = route(&method, &path);
        let mut head = format!("HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n", body.len());
        for (k, v) in extra {
            head.push_str(&format!("{k}: {v}\r\n"));
        }
        let _ = stream.write_all(format!("{head}\r\n{body}").as_bytes());
    }

    fn http() -> Http {
        Http::with_timeouts(Duration::from_secs(2), Duration::from_secs(3))
    }

    fn not_found() -> (u16, Vec<(&'static str, String)>, String) {
        (404, vec![], "not found".into())
    }

    #[test]
    fn resource_metadata_means_oauth() {
        let (base, seen) = mock(|m, p| match (m, p) {
            ("GET", "/.well-known/oauth-protected-resource/mcp") => (200, vec![], r#"{"resource":"x","authorization_servers":["https://as"]}"#.into()),
            _ => not_found(),
        });
        let url = format!("{base}/mcp");
        assert_eq!(probe(&http(), &url), Probe::Login { metadata: Some(format!("{base}/.well-known/oauth-protected-resource/mcp")) });
        assert_eq!(seen.lock().unwrap().len(), 1, "no initialize needed");
    }

    #[test]
    fn root_metadata_is_tried_after_the_path_form() {
        let (base, _) = mock(|m, p| match (m, p) {
            ("GET", "/.well-known/oauth-protected-resource") => (200, vec![], r#"{"authorization_servers":[]}"#.into()),
            _ => not_found(),
        });
        assert!(matches!(probe(&http(), &format!("{base}/mcp")), Probe::Login { metadata: Some(m) } if m.ends_with("/oauth-protected-resource")));
    }

    #[test]
    fn a_401_needs_login_and_keeps_the_metadata_hint() {
        let (base, seen) = mock(|m, p| match (m, p) {
            ("POST", "/mcp") => (401, vec![("WWW-Authenticate", r#"Bearer resource_metadata="https://h/prm""#.into())], String::new()),
            _ => not_found(),
        });
        assert_eq!(probe(&http(), &format!("{base}/mcp")), Probe::Login { metadata: Some("https://h/prm".into()) });
        let seen = seen.lock().unwrap();
        let (_, _, headers) = seen.iter().find(|(m, _, _)| m == "POST").unwrap();
        let header = |n: &str| headers.iter().find(|(k, _)| k == n).map(|(_, v)| v.as_str());
        assert_eq!(header("content-type"), Some("application/json"));
        assert_eq!(header("accept"), Some("application/json, text/event-stream"));
        assert!(seen.iter().all(|(_, _, h)| h.iter().all(|(k, _)| k != "authorization")), "never sends credentials");
    }

    #[test]
    fn a_2xx_initialize_needs_no_login() {
        let (base, _) = mock(|m, p| match (m, p) {
            ("POST", "/mcp") => (200, vec![("Content-Type", "application/json".into())], r#"{"jsonrpc":"2.0","id":0,"result":{}}"#.into()),
            // A catch-all page is not resource metadata.
            ("GET", _) => (200, vec![], "<html></html>".into()),
            _ => not_found(),
        });
        assert_eq!(probe(&http(), &format!("{base}/mcp")), Probe::Open);
    }

    #[test]
    fn an_open_event_stream_still_counts_as_no_login() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                std::thread::spawn(move || {
                    let mut buf = [0u8; 4096];
                    let n = stream.read(&mut buf).unwrap_or(0);
                    if buf[..n].starts_with(b"GET") {
                        let _ = stream.write_all(b"HTTP/1.1 404 X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                        return;
                    }
                    // Headers, then an event stream that never ends.
                    let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\n");
                    std::thread::sleep(Duration::from_secs(10));
                });
            }
        });
        let started = std::time::Instant::now();
        assert_eq!(probe(&http(), &format!("{base}/mcp")), Probe::Open);
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn other_statuses_still_offer_login() {
        let (base, _) = mock(|_, _| not_found());
        assert_eq!(probe(&http(), &format!("{base}/mcp")), Probe::Login { metadata: None });
    }

    #[test]
    fn a_closed_port_is_unreachable() {
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        assert!(matches!(probe(&http(), &format!("http://127.0.0.1:{port}/mcp")), Probe::Unreachable(_)));
        assert!(matches!(probe(&http(), "not a url"), Probe::Unreachable(_)));
    }
}
