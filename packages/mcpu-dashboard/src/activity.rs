//! Tails the activity log mcpu CLI runs append to: `$XDG_STATE_HOME/mcpu/activity.jsonl`,
//! which rotates to `activity.1.jsonl` at 5 MB.

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use serde::Deserialize;

/// Events kept in memory.
pub const CAPACITY: usize = 1000;
pub const FILE: &str = "activity.jsonl";
pub const ROTATED: &str = "activity.1.jsonl";

/// One line: `{ ts, pid, cwd, type, server, tool?, durationMs?, ok?, message? }`.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ActivityEvent {
    /// Position in the dashboard's log, for row keys.
    #[serde(skip)]
    pub seq: u64,
    /// Epoch milliseconds.
    pub ts: u64,
    #[serde(default)]
    pub pid: Option<u32>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(rename = "type")]
    pub kind: String,
    pub server: String,
    #[serde(default)]
    pub tool: Option<String>,
    #[serde(default)]
    pub duration_ms: Option<f64>,
    #[serde(default)]
    pub ok: Option<bool>,
    #[serde(default)]
    pub message: Option<String>,
}

/// Where the last read stopped: the file it read (by inode) and the byte after the last full line.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cursor {
    started: bool,
    id: Option<u64>,
    offset: u64,
}

#[cfg(unix)]
fn file_id(p: &Path) -> Option<u64> {
    std::os::unix::fs::MetadataExt::ino(&std::fs::metadata(p).ok()?).into()
}

#[cfg(not(unix))]
fn file_id(p: &Path) -> Option<u64> {
    p.is_file().then_some(0)
}

/// Events from `offset` on. Without `to_end`, a last line with no newline yet is left for
/// the next read. Returns the offset after what was consumed.
fn read_from(path: &Path, offset: u64, to_end: bool, out: &mut Vec<ActivityEvent>) -> u64 {
    let Ok(mut f) = std::fs::File::open(path) else { return offset };
    let mut buf = Vec::new();
    if f.seek(SeekFrom::Start(offset)).is_err() || f.read_to_end(&mut buf).is_err() {
        return offset;
    }
    let used = if to_end { buf.len() } else { buf.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1) };
    for line in buf[..used].split(|&b| b == b'\n') {
        if let Ok(e) = serde_json::from_slice::<ActivityEvent>(line) {
            out.push(e);
        }
    }
    offset + used as u64
}

/// New events in `dir` since `cursor`, oldest first.
pub fn read(dir: &Path, cursor: &Cursor) -> (Vec<ActivityEvent>, Cursor) {
    let (cur, old) = (dir.join(FILE), dir.join(ROTATED));
    let id = file_id(&cur);
    let mut events = Vec::new();
    let offset = match cursor.id {
        _ if !cursor.started => {
            read_from(&old, 0, true, &mut events);
            read_from(&cur, 0, false, &mut events)
        }
        Some(seen) if id == Some(seen) => {
            let len = std::fs::metadata(&cur).map_or(0, |m| m.len());
            // A shorter file was truncated: start over.
            read_from(&cur, if len < cursor.offset { 0 } else { cursor.offset }, false, &mut events)
        }
        seen => {
            // Rotated: finish the old file, then read the new one from the start.
            if seen.is_some() && file_id(&old) == seen {
                read_from(&old, cursor.offset, true, &mut events);
            }
            read_from(&cur, 0, false, &mut events)
        }
    };
    if events.len() > CAPACITY {
        events.drain(..events.len() - CAPACITY);
    }
    (events, Cursor { started: true, id, offset })
}

#[derive(Debug, Default)]
pub struct ActivityLog {
    /// Oldest first.
    pub events: Vec<ActivityEvent>,
    pub cursor: Cursor,
    next_seq: u64,
}

impl ActivityLog {
    pub fn loaded(&self) -> bool {
        self.cursor.started
    }

    pub fn append(&mut self, events: Vec<ActivityEvent>, cursor: Cursor) {
        for mut e in events {
            self.next_seq += 1;
            e.seq = self.next_seq;
            self.events.push(e);
        }
        if self.events.len() > CAPACITY {
            self.events.drain(..self.events.len() - CAPACITY);
        }
        self.cursor = cursor;
    }

    /// Newest first, keeping events that match both filters (`None` matches all) and
    /// the search over tool, server and message.
    pub fn filtered<'a>(&'a self, server: Option<&'a str>, kind: Option<&'a str>, query: &'a str) -> impl Iterator<Item = &'a ActivityEvent> {
        self.events.iter().rev().filter(move |e| {
            server.is_none_or(|s| e.server == s)
                && kind.is_none_or(|k| e.kind == k)
                && crate::search::matches(query, &[e.tool.as_deref().unwrap_or(""), &e.server, e.message.as_deref().unwrap_or("")])
        })
    }

    /// Server names seen in the log, sorted by [`crate::config::name_order`].
    pub fn servers(&self) -> Vec<String> {
        let set: std::collections::BTreeSet<&str> = self.events.iter().map(|e| e.server.as_str()).collect();
        let mut names: Vec<String> = set.into_iter().map(str::to_owned).collect();
        names.sort_by(|a, b| crate::config::name_order(a, b));
        names
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::targets::tests::temp_dir;
    use std::io::Write;

    fn line(ts: u64, kind: &str, server: &str) -> String {
        format!(r#"{{"ts":{ts},"pid":7,"cwd":"/w","type":"{kind}","server":"{server}","tool":"t","durationMs":12,"ok":true}}"#) + "\n"
    }

    fn append(path: &Path, text: &str) {
        std::fs::OpenOptions::new().create(true).append(true).open(path).unwrap().write_all(text.as_bytes()).unwrap();
    }

    fn tss(events: &[ActivityEvent]) -> Vec<u64> {
        events.iter().map(|e| e.ts).collect()
    }

    #[test]
    fn reads_new_lines_and_waits_for_partial_ones() {
        let dir = temp_dir("activity-tail");
        let file = dir.join(FILE);
        let (none, c) = read(&dir, &Cursor::default());
        assert!(none.is_empty());
        append(&file, &(line(1, "call", "a") + &line(2, "error", "b")));
        let (ev, c) = read(&dir, &c);
        assert_eq!(tss(&ev), [1, 2], "file created after the first read");
        assert_eq!((ev[0].pid, ev[0].duration_ms, ev[0].cwd.as_deref()), (Some(7), Some(12.0), Some("/w")));

        let third = line(3, "call", "a");
        append(&file, &third[..20]);
        let (ev, c) = read(&dir, &c);
        assert!(ev.is_empty(), "partial line held back");
        append(&file, &third[20..]);
        append(&file, "not json\n");
        let (ev, c) = read(&dir, &c);
        assert_eq!(tss(&ev), [3], "completed line read, bad line skipped");
        let (ev, _) = read(&dir, &c);
        assert!(ev.is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn follows_rotation_and_truncation() {
        let dir = temp_dir("activity-rotate");
        let (file, old) = (dir.join(FILE), dir.join(ROTATED));
        append(&old, &line(1, "call", "a"));
        append(&file, &line(2, "call", "a"));
        let (ev, c) = read(&dir, &Cursor::default());
        assert_eq!(tss(&ev), [1, 2], "first read includes the rotated file");

        // More lines land, then the writer rotates and starts a new file.
        append(&file, &line(3, "call", "a"));
        std::fs::rename(&file, &old).unwrap();
        append(&file, &line(4, "call", "a"));
        let (ev, c) = read(&dir, &c);
        assert_eq!(tss(&ev), [3, 4], "rest of the old file, then the new one");

        std::fs::write(&file, "").unwrap();
        let (_, c) = read(&dir, &c);
        append(&file, &line(5, "call", "a"));
        let (ev, _) = read(&dir, &c);
        assert_eq!(tss(&ev), [5], "truncated file read from the start");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn keeps_the_newest_capacity_events_and_filters() {
        let mut log = ActivityLog::default();
        let ev = |ts: u64, kind: &str, server: &str| ActivityEvent { ts, kind: kind.into(), server: server.into(), ..Default::default() };
        log.append((0..CAPACITY as u64 + 5).map(|t| ev(t, "call", "a")).collect(), Cursor::default());
        assert_eq!(log.events.len(), CAPACITY);
        assert_eq!(log.events[0].ts, 5);
        let mut log = ActivityLog::default();
        let mut failed = ev(2, "error", "b");
        (failed.tool, failed.message) = (Some("read_file".into()), Some("ENOENT: no such file".into()));
        log.append(vec![ev(1, "call", "a"), failed, ev(3, "call", "b")], Cursor::default());
        let pick = |s, k, q| log.filtered(s, k, q).map(|e| e.ts).collect::<Vec<_>>();
        assert_eq!(pick(None, None, ""), [3, 2, 1]);
        assert_eq!(pick(Some("b"), None, ""), [3, 2]);
        assert_eq!(pick(None, Some("call"), ""), [3, 1]);
        assert_eq!(pick(None, None, "enoent"), [2], "message");
        assert_eq!(pick(None, None, "READ_FILE"), [2], "tool");
        assert_eq!(pick(None, None, "b"), [3, 2], "server");
        assert_eq!(pick(None, Some("call"), "b"), [3], "search and chips combine");
        assert_eq!(log.servers(), ["a", "b"]);
        assert_eq!(log.events.iter().map(|e| e.seq).collect::<Vec<_>>(), [1, 2, 3]);
        log.append(vec![ev(4, "call", "Zed"), ev(5, "call", "B")], Cursor::default());
        assert_eq!(log.servers(), ["a", "B", "b", "Zed"], "case-insensitive");
    }
}
