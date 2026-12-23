//! Best-effort notice to running mcpu daemons after the dashboard changes config or OAuth
//! state. The dashboard never reads data from a daemon.

use std::path::Path;
use std::time::Duration;

use serde::Deserialize;

/// One daemon file: `{ pid, ppid, port, startTime }`. `ppid` 0 means a shared daemon.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct DaemonFile {
    pub pid: u32,
    pub ppid: u32,
    pub port: u16,
}

/// The reload request a daemon understands.
pub fn reload_url(port: u16) -> String {
    format!("http://127.0.0.1:{port}/api/daemon/_reload")
}

/// Asks each live daemon in `dir` (`$XDG_DATA_HOME/mcpu`) to reload. Failures are ignored.
pub fn notify_daemons(dir: &Path) {
    let config = rune_http::ClientConfig::new().proxy(rune_http::ProxyConfig::None).connect_timeout(Some(Duration::from_secs(1))).timeout(Some(Duration::from_secs(5)));
    let client = rune_http::Client::with_config(config);
    for d in discover(dir, pid_alive) {
        let _ = client.send(&rune_http::Request::post(reload_url(d.port)));
    }
}

/// Whether `name` looks like `daemon.<ppid>-<pid>.json`.
fn is_daemon_file(name: &str) -> bool {
    let Some(mid) = name.strip_prefix("daemon.").and_then(|n| n.strip_suffix(".json")) else {
        return false;
    };
    let Some((ppid, pid)) = mid.split_once('-') else { return false };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    digits(ppid) && digits(pid)
}

pub fn parse(json: &str) -> Result<DaemonFile, String> {
    serde_json::from_str(json).map_err(|e| e.to_string())
}

/// Daemons in `dir` whose pid passes `alive`, sorted shared first, then by pid.
/// Unreadable or malformed files are skipped.
pub fn discover(dir: &Path, alive: impl Fn(u32) -> bool) -> Vec<DaemonFile> {
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<DaemonFile> = entries
        .flatten()
        .filter(|e| e.file_name().to_str().is_some_and(is_daemon_file))
        .filter_map(|e| std::fs::read_to_string(e.path()).ok())
        .filter_map(|text| parse(&text).ok())
        .filter(|d| alive(d.pid))
        .collect();
    out.sort_by_key(|d| (d.ppid != 0, d.pid));
    out
}

/// Whether a process with `pid` exists (signal 0 probes without sending anything).
#[cfg(unix)]
pub fn pid_alive(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else { return false };
    if pid <= 0 {
        return false;
    }
    // SAFETY: kill with signal 0 only checks that the process exists.
    let rc = unsafe { libc::kill(pid, 0) };
    rc == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

#[cfg(not(unix))]
pub fn pid_alive(_pid: u32) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::targets::tests::temp_dir;
    use std::io::{Read, Write};

    #[test]
    fn parses_a_daemon_file() {
        let d = parse(r#"{ "pid": 42, "ppid": 0, "port": 7777, "startTime": "2026-12-23T10:00:00.000Z" }"#).unwrap();
        assert_eq!(d, DaemonFile { pid: 42, ppid: 0, port: 7777 });
        assert!(parse("{ \"pid\": 1 }").is_err());
    }

    #[test]
    fn matches_only_daemon_file_names() {
        assert!(is_daemon_file("daemon.0-123.json"));
        assert!(is_daemon_file("daemon.88-123.json"));
        assert!(!is_daemon_file("daemon.json"));
        assert!(!is_daemon_file("daemon.a-1.json"));
        assert!(!is_daemon_file("daemon.1-2.json.bak"));
        assert!(!is_daemon_file("oauth.json"));
    }

    #[test]
    fn discovers_live_daemons_and_drops_dead_and_broken_ones() {
        let dir = temp_dir("discover");
        let write = |name: &str, body: &str| std::fs::write(dir.join(name), body).unwrap();
        write("daemon.500-11.json", r#"{"pid":11,"ppid":500,"port":4001,"startTime":"t"}"#);
        write("daemon.0-10.json", r#"{"pid":10,"ppid":0,"port":4000,"startTime":"t"}"#);
        write("daemon.0-12.json", r#"{"pid":12,"ppid":0,"port":4002,"startTime":"t"}"#);
        write("daemon.0-13.json", "not json");
        write("other.json", r#"{"pid":14,"ppid":0,"port":4004}"#);

        let found = discover(&dir, |pid| pid != 12);
        let pids: Vec<u32> = found.iter().map(|d| d.pid).collect();
        assert_eq!(pids, [10, 11], "shared first, dead pid 12 and broken files dropped");
        assert_eq!(found[0].port, 4000);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn missing_dir_is_empty() {
        assert!(discover(Path::new("/nonexistent/mcpu-dash"), |_| true).is_empty());
    }

    #[test]
    fn own_pid_is_alive() {
        assert!(pid_alive(std::process::id()));
    }

    #[test]
    fn notify_posts_reload_to_live_daemons_and_ignores_failures() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0u8; 1024];
            let n = s.read(&mut buf).unwrap();
            s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n").unwrap();
            String::from_utf8_lossy(&buf[..n]).into_owned()
        });
        let dir = temp_dir("notify");
        let me = std::process::id();
        std::fs::write(dir.join(format!("daemon.0-{me}.json")), format!(r#"{{"pid":{me},"ppid":0,"port":{port}}}"#)).unwrap();
        // A live pid whose port refuses connections must not stop the others.
        std::fs::write(dir.join(format!("daemon.1-{me}.json")), format!(r#"{{"pid":{me},"ppid":1,"port":1}}"#)).unwrap();
        notify_daemons(&dir);
        let request = server.join().unwrap();
        assert!(request.starts_with("POST /api/daemon/_reload HTTP/1.1"), "{request}");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
