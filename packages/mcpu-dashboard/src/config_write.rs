//! Writes one server entry of an mcpu config file and keeps the rest: other keys, unknown
//! fields and key order. Writes are atomic, keep a `.bak` copy, and are refused when the file
//! changed since it was read.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use serde_json::{Map, Value};

use crate::config;

/// A config file as read before an edit.
#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub path: PathBuf,
    /// `None` when the file does not exist.
    text: Option<String>,
    mtime: Option<SystemTime>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Change {
    /// Adds `name`, or replaces the entry `old` in place, renaming it to `name`.
    Put { old: Option<String>, name: String, value: Value },
    Delete(String),
}

#[derive(Clone, Debug, PartialEq)]
pub enum WriteError {
    /// Nothing was written: the entry or the file is not valid.
    Invalid(String),
    /// Nothing was written: the file changed on disk since it was read.
    Changed,
    Io(String),
}

impl Snapshot {
    /// Reads `path`. A missing file reads as empty.
    pub fn read(path: &Path) -> Result<Snapshot, String> {
        let (text, mtime) = match std::fs::read_to_string(path) {
            Ok(text) => (Some(text), std::fs::metadata(path).and_then(|m| m.modified()).ok()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (None, None),
            Err(e) => return Err(format!("{}: {e}", path.display())),
        };
        Ok(Snapshot { path: path.to_path_buf(), text, mtime })
    }

    /// The file's top-level object; empty for a missing file.
    pub fn object(&self) -> Result<Map<String, Value>, String> {
        let Some(text) = &self.text else { return Ok(Map::new()) };
        match serde_json::from_str(text) {
            Ok(Value::Object(map)) => Ok(map),
            Ok(_) => Err(format!("{} does not hold a JSON object.", self.path.display())),
            Err(e) => Err(format!("{} is not valid JSON: {e}", self.path.display())),
        }
    }

    /// The entry `name` as the file holds it.
    pub fn entry(&self, name: &str) -> Result<Option<Value>, String> {
        Ok(self.object()?.get(name).cloned())
    }

    fn changed(&self) -> Result<bool, String> {
        Ok(Snapshot::read(&self.path)? != *self)
    }
}

/// Checks a server name and entry the way loading the file would.
pub fn check(name: &str, value: &Value) -> Result<(), String> {
    if name.trim().is_empty() {
        return Err("Enter a server name.".into());
    }
    if name.trim() != name {
        return Err("The server name can't start or end with a space.".into());
    }
    if config::is_global_key(name) {
        return Err(format!("\"{name}\" is a settings key, not a server name."));
    }
    let mut one = Map::new();
    one.insert(name.to_owned(), value.clone());
    config::parse(&Value::Object(one).to_string()).map(|_| ())
}

/// Applies `change` to the file `snap` was read from.
pub fn apply(snap: &Snapshot, change: &Change) -> Result<(), WriteError> {
    if let Change::Put { name, value, .. } = change {
        check(name, value).map_err(WriteError::Invalid)?;
    }
    if snap.changed().map_err(WriteError::Io)? {
        return Err(WriteError::Changed);
    }
    let mut map = snap.object().map_err(WriteError::Invalid)?;
    let file = snap.path.display();
    match change {
        Change::Put { old, name, value } => {
            if old.as_ref() != Some(name) && map.contains_key(name) {
                return Err(WriteError::Invalid(format!("{file} already has a server named \"{name}\".")));
            }
            match old.as_ref().filter(|o| map.contains_key(*o)) {
                Some(old) => map = map.into_iter().map(|(k, v)| if k == *old { (name.clone(), value.clone()) } else { (k, v) }).collect(),
                None => {
                    map.insert(name.clone(), value.clone());
                }
            }
        }
        Change::Delete(name) => {
            if map.shift_remove(name).is_none() {
                return Err(WriteError::Invalid(format!("{file} has no server named \"{name}\".")));
            }
        }
    }
    let text = serde_json::to_string_pretty(&Value::Object(map)).map_err(|e| WriteError::Io(e.to_string()))? + "\n";
    write(&snap.path, &text, snap.text.is_some()).map_err(WriteError::Io)
}

/// Where the previous file goes before a write.
pub fn backup_path(path: &Path) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(".bak");
    path.with_file_name(name)
}

/// Copies the old file to `.bak`, then writes a temp file in the same dir and renames it over
/// the old one. The file keeps its mode; a new file is owner-only.
fn write(path: &Path, text: &str, existed: bool) -> Result<(), String> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let fail = |e: std::io::Error| format!("{}: {e}", path.display());
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir).map_err(fail)?;
    let mode = if existed { std::fs::metadata(path).map_err(fail)?.permissions().mode() & 0o7777 } else { 0o600 };
    if existed {
        std::fs::copy(path, backup_path(path)).map_err(fail)?;
    }

    let mut rand = [0u8; 4];
    getrandom::fill(&mut rand).map_err(|e| e.to_string())?;
    let hex: String = rand.iter().map(|b| format!("{b:02x}")).collect();
    let tmp = PathBuf::from(format!("{}.{}.{hex}.tmp", path.display(), std::process::id()));
    let result = (|| {
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&tmp)?;
        f.write_all(text.as_bytes())?;
        f.set_permissions(std::fs::Permissions::from_mode(mode))?;
        f.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result.map_err(fail)
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use serde_json::json;

    use super::*;
    use crate::targets::tests::temp_dir;

    const FILE: &str = r#"{
  "execEnabled": false,
  "b": { "command": "b", "custom": [1, 2] },
  "a": { "url": "https://a/mcp", "usage": "info" },
  "workspaceDir": "/w"
}"#;

    fn file(name: &str, body: &str) -> PathBuf {
        let p = temp_dir(name).join("config.json");
        std::fs::write(&p, body).unwrap();
        p
    }

    fn mode(p: &Path) -> u32 {
        std::fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    fn read(p: &Path) -> String {
        std::fs::read_to_string(p).unwrap()
    }

    fn put(old: Option<&str>, name: &str, value: Value) -> Change {
        Change::Put { old: old.map(str::to_owned), name: name.into(), value }
    }

    fn keys(p: &Path) -> Vec<String> {
        Snapshot::read(p).unwrap().object().unwrap().keys().cloned().collect()
    }

    #[test]
    fn edits_keep_other_keys_unknown_fields_and_order() {
        let p = file("write-keep", FILE);
        let snap = Snapshot::read(&p).unwrap();
        apply(&snap, &put(Some("b"), "b2", json!({ "command": "b", "custom": [1, 2], "args": ["x"] }))).unwrap();
        assert_eq!(keys(&p), ["execEnabled", "b2", "a", "workspaceDir"], "renamed in place, settings kept");
        let text = read(&p);
        assert!(text.ends_with("}\n") && text.contains("\n  \"a\": {\n    \"url\""), "2-space JSON with a newline: {text}");
        assert!(text.contains("\"usage\": \"info\""), "unknown fields of other entries kept");

        let snap = Snapshot::read(&p).unwrap();
        apply(&snap, &put(None, "c", json!({ "type": "websocket", "url": "wss://c" }))).unwrap();
        assert_eq!(keys(&p).last().map(String::as_str), Some("c"), "added at the end");
        let snap = Snapshot::read(&p).unwrap();
        apply(&snap, &Change::Delete("b2".into())).unwrap();
        assert_eq!(keys(&p), ["execEnabled", "a", "workspaceDir", "c"], "order kept on delete");
    }

    #[test]
    fn writes_back_up_the_old_file_and_keep_its_mode() {
        let p = file("write-mode", FILE);
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o644)).unwrap();
        apply(&Snapshot::read(&p).unwrap(), &Change::Delete("a".into())).unwrap();
        assert_eq!(read(&backup_path(&p)), FILE, "previous file in .bak");
        assert_eq!(mode(&p), 0o644);
        let leftovers: Vec<_> = std::fs::read_dir(p.parent().unwrap()).unwrap().filter_map(|e| e.ok()).filter(|e| e.path().extension().is_some_and(|x| x == "tmp")).collect();
        assert!(leftovers.is_empty(), "temp file renamed away");

        let new = p.with_file_name("sub").join("new.json");
        apply(&Snapshot::read(&new).unwrap(), &put(None, "x", json!({ "command": "x" }))).unwrap();
        assert_eq!(mode(&new), 0o600, "new files are owner-only");
        assert!(!backup_path(&new).exists(), "nothing to back up");
        assert_eq!(read(&new), "{\n  \"x\": {\n    \"command\": \"x\"\n  }\n}\n");
    }

    #[test]
    fn a_file_changed_since_it_was_read_is_not_written() {
        let p = file("write-conflict", FILE);
        let snap = Snapshot::read(&p).unwrap();
        let theirs = FILE.replace("https://a/mcp", "https://a2/mcp");
        std::fs::write(&p, &theirs).unwrap();
        assert_eq!(apply(&snap, &Change::Delete("a".into())), Err(WriteError::Changed));
        assert_eq!(read(&p), theirs);
        std::fs::remove_file(&p).unwrap();
        assert_eq!(apply(&snap, &Change::Delete("a".into())), Err(WriteError::Changed), "removed");
        assert!(!backup_path(&p).exists());
    }

    #[test]
    fn invalid_entries_and_files_are_not_written() {
        let p = file("write-invalid", FILE);
        let snap = Snapshot::read(&p).unwrap();
        let invalid = |c: Change| match apply(&snap, &c) {
            Err(WriteError::Invalid(e)) => e,
            other => panic!("expected invalid, got {other:?}"),
        };
        assert!(invalid(put(None, "x", json!({ "args": [] }))).contains("must have either 'command'"));
        assert!(invalid(put(None, "x", json!({ "url": "https://x", "headers": { "h": 1 } }))).contains("Invalid config"));
        assert!(invalid(put(None, "execEnabled", json!({ "command": "x" }))).contains("settings key"));
        assert!(invalid(put(None, "", json!({ "command": "x" }))).contains("server name"));
        assert!(invalid(put(None, "a", json!({ "command": "x" }))).contains("already has a server named \"a\""));
        assert!(invalid(put(Some("b"), "a", json!({ "command": "x" }))).contains("already has"), "rename onto another");
        assert!(invalid(Change::Delete("zzz".into())).contains("no server named"));
        assert_eq!(read(&p), FILE);

        let broken = file("write-broken", r#"{ "a": { "command": "x" }, }"#);
        let err = apply(&Snapshot::read(&broken).unwrap(), &put(None, "b", json!({ "command": "b" })));
        assert!(matches!(err, Err(WriteError::Invalid(e)) if e.contains("not valid JSON")));
        assert!(!backup_path(&broken).exists());
    }
}
