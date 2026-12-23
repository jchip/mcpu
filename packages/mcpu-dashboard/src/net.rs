//! Blocking HTTP over `rune-http`, with the OS TLS stack (via `native-tls`) for `https://`.
//! Redirects are never followed.

use std::io::{self, Read, Write};
use std::sync::Arc;
use std::time::Duration;

use rune_http::{IoStream, Method, Request, TlsConnector};
use serde_json::Value;

const MAX_BODY: usize = 4 << 20;

struct NativeTls(native_tls::TlsConnector);

struct TlsIo(native_tls::TlsStream<Box<dyn IoStream>>);

impl Read for TlsIo {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

impl Write for TlsIo {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

impl IoStream for TlsIo {
    fn set_read_timeout(&mut self, timeout: Option<Duration>) -> io::Result<()> {
        self.0.get_mut().set_read_timeout(timeout)
    }
    fn set_write_timeout(&mut self, timeout: Option<Duration>) -> io::Result<()> {
        self.0.get_mut().set_write_timeout(timeout)
    }
}

impl TlsConnector for NativeTls {
    fn connect(&self, host: &str, stream: Box<dyn IoStream>) -> rune_http::Result<Box<dyn IoStream>> {
        match self.0.connect(host, stream) {
            Ok(s) => Ok(Box::new(TlsIo(s))),
            Err(native_tls::HandshakeError::Failure(e)) => Err(rune_http::Error::Tls(e.to_string())),
            Err(native_tls::HandshakeError::WouldBlock(_)) => Err(rune_http::Error::Tls("TLS handshake would block".into())),
        }
    }
}

pub struct Resp {
    pub status: u16,
    pub www_authenticate: Option<String>,
    pub body: Vec<u8>,
}

impl Resp {
    pub fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub fn json(&self) -> Option<Value> {
        serde_json::from_slice(&self.body).ok()
    }

    /// `error: error_description` from an OAuth error body, or the status.
    pub fn error(&self) -> String {
        let json = self.json();
        let field = |k: &str| json.as_ref().and_then(|j| j.get(k)).and_then(Value::as_str).map(str::to_owned);
        match (field("error"), field("error_description")) {
            (Some(e), Some(d)) => format!("{e}: {d} (HTTP {})", self.status),
            (Some(e), None) => format!("{e} (HTTP {})", self.status),
            _ => format!("HTTP {}", self.status),
        }
    }
}

pub struct Http {
    client: rune_http::Client,
}

impl Http {
    pub fn new() -> Http {
        Http::with_timeouts(Duration::from_secs(10), Duration::from_secs(30))
    }

    /// `total` covers connect, headers and body.
    pub fn with_timeouts(connect: Duration, total: Duration) -> Http {
        let config = rune_http::ClientConfig::new().connect_timeout(Some(connect)).timeout(Some(total)).user_agent("mcpu-dashboard");
        let mut client = rune_http::Client::with_config(config);
        if let Ok(tls) = native_tls::TlsConnector::new() {
            client = client.with_tls(Arc::new(NativeTls(tls)));
        }
        Http { client }
    }

    pub fn send(&self, method: Method, url: &str, headers: &[(&str, String)], body: Option<Vec<u8>>) -> Result<Resp, String> {
        self.send_with(method, url, headers, body, true)
    }

    /// Like [`Self::send`], but the body is left unread (it may be an open event stream).
    pub fn send_head(&self, method: Method, url: &str, headers: &[(&str, String)], body: Option<Vec<u8>>) -> Result<Resp, String> {
        self.send_with(method, url, headers, body, false)
    }

    fn send_with(&self, method: Method, url: &str, headers: &[(&str, String)], body: Option<Vec<u8>>, read_body: bool) -> Result<Resp, String> {
        let mut req = Request::new(method, url.to_owned());
        for (k, v) in headers {
            req = req.header(*k, v.clone());
        }
        if let Some(body) = body {
            req = req.body(body);
        }
        let resp = self.client.send(&req).map_err(|e| format!("{url}: {e}"))?;
        let status = resp.status();
        let www_authenticate = resp.header("www-authenticate").map(str::to_owned);
        let body = if read_body { resp.read_to_end_limited(MAX_BODY).map_err(|e| format!("{url}: {e}"))? } else { Vec::new() };
        Ok(Resp { status, www_authenticate, body })
    }

    pub fn post_json(&self, url: &str, body: &Value) -> Result<Resp, String> {
        let headers = [("Content-Type", "application/json".into()), ("Accept", "application/json".into())];
        self.send(Method::Post, url, &headers, Some(body.to_string().into_bytes()))
    }

    /// POSTs a form. `basic` adds HTTP Basic client authentication.
    pub fn post_form(&self, url: &str, fields: &[(&str, &str)], basic: Option<String>) -> Result<Resp, String> {
        let body = url::form_urlencoded::Serializer::new(String::new()).extend_pairs(fields).finish();
        let mut headers = vec![("Content-Type", "application/x-www-form-urlencoded".to_owned()), ("Accept", "application/json".to_owned())];
        if let Some(b) = basic {
            headers.push(("Authorization", b));
        }
        self.send(Method::Post, url, &headers, Some(body.into_bytes()))
    }
}
