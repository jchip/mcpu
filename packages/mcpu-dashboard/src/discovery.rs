//! Finds running mcpu daemons from their `daemon.<ppid>-<pid>.json` files.

use std::path::{Path, PathBuf};

use serde::Deserialize;

/// One daemon file: `{ pid, ppid, port, startTime }`. `ppid` 0 means a shared daemon.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonFile {
    pub pid: u32,
    pub ppid: u32,
    pub port: u16,
    #[serde(default)]
    pub start_time: String,
}

impl DaemonFile {
    pub fn label(&self) -> String {
        if self.ppid == 0 {
            format!("shared · pid {} · :{}", self.pid, self.port)
        } else {
            format!("ppid {} · pid {} · :{}", self.ppid, self.pid, self.port)
        }
    }
}

/// `$XDG_DATA_HOME/mcpu`, or `~/.local/share/mcpu`.
pub fn data_dir() -> PathBuf {
    match std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        Some(xdg) => PathBuf::from(xdg).join("mcpu"),
        None => {
            let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
            home.join(".local").join("share").join("mcpu")
        }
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

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mcpu-dash-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn parses_a_daemon_file() {
        let d = parse(r#"{ "pid": 42, "ppid": 0, "port": 7777, "startTime": "2026-12-23T10:00:00.000Z" }"#).unwrap();
        assert_eq!(d, DaemonFile { pid: 42, ppid: 0, port: 7777, start_time: "2026-12-23T10:00:00.000Z".into() });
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
}
