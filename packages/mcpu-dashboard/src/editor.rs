//! The server editor: a form over one config entry, or its raw JSON.
//! Fields the form does not know stay as the file holds them.

use std::path::PathBuf;

use rune::TextEdit;
use serde_json::{Map, Value};

use crate::config_write::{self, Change, Snapshot, WriteError};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Stdio,
    Http,
    WebSocket,
}

pub const KINDS: [(Kind, &str); 3] = [(Kind::Stdio, "stdio"), (Kind::Http, "http"), (Kind::WebSocket, "websocket")];

pub const AUTH_METHODS: [&str; 3] = ["none", "client_secret_basic", "client_secret_post"];

/// One env variable or header row.
#[derive(Default)]
pub struct Pair {
    pub key: TextEdit,
    pub value: TextEdit,
}

/// The `oauth` block's fields.
#[derive(Default)]
pub struct OAuthFields {
    pub client_id: TextEdit,
    pub client_secret: TextEdit,
    pub scope: TextEdit,
    pub redirect_uri: TextEdit,
    pub method: Option<&'static str>,
}

pub struct Editor {
    /// The entry's name in its file; `None` when adding.
    pub original: Option<String>,
    /// Files it can be saved to. Only adding offers more than one.
    pub files: Vec<PathBuf>,
    pub file: usize,
    snap: Snapshot,
    pub name: TextEdit,
    pub kind: Kind,
    pub command: TextEdit,
    /// One argument per line.
    pub args: TextEdit,
    pub env: Vec<Pair>,
    pub url: TextEdit,
    pub headers: Vec<Pair>,
    pub oauth: Option<OAuthFields>,
    /// Editing the raw JSON instead of the form.
    pub raw: bool,
    pub json: TextEdit,
    pub error: Option<String>,
    /// Env, header and client secret values are masked.
    masked: bool,
    /// The entry the form was loaded from; keys the form does not show are kept from it.
    base: Map<String, Value>,
}

fn strings(v: Option<&Value>, what: &str) -> Result<Vec<String>, String> {
    match v {
        None => Ok(Vec::new()),
        Some(Value::Array(items)) => items.iter().map(|i| i.as_str().map(str::to_owned).ok_or_else(|| format!("{what} must be strings"))).collect(),
        Some(_) => Err(format!("{what} must be a list")),
    }
}

fn pairs(v: Option<&Value>, what: &str) -> Result<Vec<Pair>, String> {
    let Some(v) = v else { return Ok(Vec::new()) };
    let map = v.as_object().ok_or_else(|| format!("{what} must be an object"))?;
    map.iter()
        .map(|(k, v)| {
            let value = v.as_str().ok_or_else(|| format!("{what} values must be strings"))?;
            Ok(Pair { key: TextEdit::new(k.clone()), value: TextEdit::new(value) })
        })
        .collect()
}

fn text(m: &Map<String, Value>, key: &str) -> Result<TextEdit, String> {
    match m.get(key) {
        None => Ok(TextEdit::default()),
        Some(Value::String(s)) => Ok(TextEdit::new(s.clone())),
        Some(_) => Err(format!("{key} must be a string")),
    }
}

/// The rows as an object; blank rows are skipped.
fn pair_map(rows: &[Pair], what: &str) -> Result<Map<String, Value>, String> {
    let mut out = Map::new();
    for row in rows {
        let key = row.key.text.trim();
        if key.is_empty() {
            if row.value.text.is_empty() {
                continue;
            }
            return Err(format!("A {what} row has a value but no name."));
        }
        if out.insert(key.to_owned(), Value::String(row.value.text.clone())).is_some() {
            return Err(format!("{what} \"{key}\" is set twice."));
        }
    }
    Ok(out)
}

/// Sets `key` to `value`, or removes it when `value` is `None`. Existing keys keep their place.
fn set(m: &mut Map<String, Value>, key: &str, value: Option<Value>) {
    match value {
        Some(v) => {
            m.insert(key.to_owned(), v);
        }
        None => {
            m.shift_remove(key);
        }
    }
}

fn nonempty(edit: &TextEdit) -> Option<Value> {
    let t = edit.text.trim();
    (!t.is_empty()).then(|| Value::String(t.to_owned()))
}

impl Editor {
    fn new(original: Option<String>, files: Vec<PathBuf>, file: usize) -> Result<Editor, String> {
        let snap = Snapshot::read(&files[file])?;
        Ok(Editor {
            original,
            files,
            file,
            snap,
            name: TextEdit::default(),
            kind: Kind::Http,
            command: TextEdit::default(),
            args: TextEdit::default(),
            env: Vec::new(),
            url: TextEdit::default(),
            headers: Vec::new(),
            oauth: None,
            raw: false,
            json: TextEdit::default(),
            error: None,
            masked: true,
            base: Map::new(),
        })
    }

    /// A blank http entry, saved to `files[0]` unless another file is picked.
    pub fn add(files: Vec<PathBuf>) -> Result<Editor, String> {
        Editor::new(None, files, 0)
    }

    /// The entry `name` of `file`. An entry the form can't show opens as JSON.
    pub fn edit(name: &str, file: PathBuf) -> Result<Editor, String> {
        let mut ed = Editor::new(Some(name.to_owned()), vec![file], 0)?;
        let entry = ed.snap.entry(name)?.ok_or_else(|| format!("{} has no server named \"{name}\".", ed.snap.path.display()))?;
        ed.name = TextEdit::new(name);
        if let Err(e) = ed.load(&entry) {
            ed.raw = true;
            ed.json = TextEdit::new(pretty(&entry));
            ed.error = Some(format!("Edit this entry as JSON: {e}."));
        }
        Ok(ed)
    }

    pub fn path(&self) -> &PathBuf {
        &self.files[self.file]
    }

    /// Picks the file a new entry goes to.
    pub fn pick_file(&mut self, i: usize) {
        if i < self.files.len() && i != self.file {
            match Snapshot::read(&self.files[i]) {
                Ok(snap) => {
                    self.file = i;
                    self.snap = snap;
                }
                Err(e) => self.error = Some(e),
            }
        }
    }

    /// Fills the form from an entry.
    fn load(&mut self, v: &Value) -> Result<(), String> {
        let m = v.as_object().ok_or("the entry must be an object")?;
        let kind = match (m.get("type").and_then(Value::as_str), m.contains_key("url")) {
            (Some("websocket"), true) => Kind::WebSocket,
            (_, true) => Kind::Http,
            _ => Kind::Stdio,
        };
        let oauth = match m.get("oauth") {
            None => None,
            Some(Value::Object(o)) => Some(OAuthFields {
                client_id: text(o, "clientId")?,
                client_secret: text(o, "clientSecret")?,
                scope: text(o, "scope")?,
                redirect_uri: text(o, "redirectUri")?,
                method: match o.get("tokenEndpointAuthMethod") {
                    None => None,
                    Some(v) => Some(AUTH_METHODS.into_iter().find(|x| v.as_str() == Some(x)).ok_or("tokenEndpointAuthMethod is not one the form knows")?),
                },
            }),
            Some(_) => return Err("oauth must be an object".into()),
        };
        let args = strings(m.get("args"), "args")?;
        (self.kind, self.command, self.url) = (kind, text(m, "command")?, text(m, "url")?);
        self.args = TextEdit::new(args.join("\n"));
        self.env = pairs(m.get("env"), "env")?;
        self.headers = pairs(m.get("headers"), "headers")?;
        self.oauth = oauth;
        self.base = m.clone();
        self.mask(self.masked);
        Ok(())
    }

    /// The entry to save: the JSON, or the form over the entry it was loaded from.
    pub fn value(&self) -> Result<Value, String> {
        if !self.raw {
            return self.build(true);
        }
        match serde_json::from_str(&self.json.text) {
            Ok(v @ Value::Object(_)) => Ok(v),
            Ok(_) => Err("The entry must be a JSON object.".into()),
            Err(e) => Err(format!("Not valid JSON: {e}")),
        }
    }

    /// The form as an entry. Unless `strict`, an empty command or URL is kept as "".
    fn build(&self, strict: bool) -> Result<Value, String> {
        let required = |edit: &TextEdit, msg: &str| match nonempty(edit) {
            Some(v) => Ok(v),
            None if strict => Err(msg.to_owned()),
            None => Ok(Value::String(String::new())),
        };
        let mut m = self.base.clone();
        match self.kind {
            Kind::Stdio => {
                let command = required(&self.command, "Enter a command.")?;
                let args: Vec<Value> = self.args.text.lines().map(|l| l.trim_end_matches('\r')).filter(|l| !l.is_empty()).map(|l| Value::String(l.into())).collect();
                let env = pair_map(&self.env, "Env")?;
                for k in ["type", "url", "headers", "oauth", "account", "profiles"] {
                    m.shift_remove(k);
                }
                set(&mut m, "command", Some(command));
                set(&mut m, "args", (!args.is_empty()).then_some(Value::Array(args)));
                set(&mut m, "env", (!env.is_empty()).then_some(Value::Object(env)));
            }
            Kind::Http => {
                let url = required(&self.url, "Enter a URL.")?;
                let headers = pair_map(&self.headers, "Header")?;
                for k in ["command", "args", "env", "extraArgs"] {
                    m.shift_remove(k);
                }
                // A typed http entry keeps its type; any other type would not be http.
                if m.get("type").is_some_and(|t| t != "http") {
                    m.shift_remove("type");
                }
                set(&mut m, "url", Some(url));
                set(&mut m, "headers", (!headers.is_empty()).then_some(Value::Object(headers)));
                let oauth = match &self.oauth {
                    None => None,
                    Some(o) => Some(Value::Object(self.oauth_block(o)?)),
                };
                set(&mut m, "oauth", oauth);
            }
            Kind::WebSocket => {
                let url = required(&self.url, "Enter a URL.")?;
                for k in ["command", "args", "env", "extraArgs", "headers", "oauth", "account", "profiles"] {
                    m.shift_remove(k);
                }
                set(&mut m, "type", Some(Value::String("websocket".into())));
                set(&mut m, "url", Some(url));
            }
        }
        Ok(Value::Object(m))
    }

    /// The `oauth` block, keeping its fields the form does not show.
    fn oauth_block(&self, o: &OAuthFields) -> Result<Map<String, Value>, String> {
        let mut m = self.base.get("oauth").and_then(Value::as_object).cloned().unwrap_or_default();
        set(&mut m, "clientId", Some(nonempty(&o.client_id).ok_or("Enter the OAuth client ID, or turn off the OAuth client.")?));
        set(&mut m, "clientSecret", nonempty(&o.client_secret));
        set(&mut m, "scope", nonempty(&o.scope));
        set(&mut m, "redirectUri", nonempty(&o.redirect_uri));
        set(&mut m, "tokenEndpointAuthMethod", o.method.map(|x| Value::String(x.into())));
        Ok(m)
    }

    /// Switches between the form and JSON. JSON the form can't show stays as JSON, with why.
    pub fn toggle_raw(&mut self) {
        self.error = None;
        if self.raw {
            let loaded = self.value().and_then(|v| self.load(&v));
            match loaded {
                Ok(()) => self.raw = false,
                Err(e) => self.error = Some(format!("Still editing as JSON: {e}")),
            }
            return;
        }
        // An empty command or URL still switches; only invalid rows stop it.
        match self.build(false) {
            Ok(v) => {
                self.json = TextEdit::new(pretty(&v));
                self.raw = true;
            }
            Err(e) => self.error = Some(e),
        }
    }

    /// Checks and writes the entry. On success, the name it was saved under.
    pub fn save(&mut self) -> Result<String, WriteError> {
        let value = self.value().map_err(WriteError::Invalid)?;
        let name = self.name.text.clone();
        let change = Change::Put { old: self.original.clone(), name: name.clone(), value };
        config_write::apply(&self.snap, &change)?;
        Ok(name)
    }

    /// Reads the file again after a conflict, so the next save goes through.
    pub fn reread(&mut self) {
        match Snapshot::read(self.path()) {
            Ok(snap) => self.snap = snap,
            Err(e) => self.error = Some(e),
        }
    }

    pub fn add_pair(&mut self) {
        let value = TextEdit::default();
        let value = if self.masked { value.secure() } else { value };
        self.pairs_mut().push(Pair { key: TextEdit::default(), value });
    }

    /// Turns the OAuth client fields on or off.
    pub fn toggle_oauth(&mut self) {
        self.oauth = if self.oauth.is_some() { None } else { Some(OAuthFields::default()) };
        self.mask(self.masked);
    }

    /// Masks or shows the values that may be secrets.
    pub fn mask(&mut self, on: bool) {
        self.masked = on;
        let oauth = self.oauth.iter_mut().map(|o| &mut o.client_secret);
        for edit in self.env.iter_mut().chain(self.headers.iter_mut()).map(|p| &mut p.value).chain(oauth) {
            edit.set_secure(on);
        }
    }

    pub fn remove_pair(&mut self, i: usize) {
        let rows = self.pairs_mut();
        if i < rows.len() {
            rows.remove(i);
        }
    }

    /// The env rows for stdio, the header rows otherwise.
    pub fn pairs_mut(&mut self) -> &mut Vec<Pair> {
        if self.kind == Kind::Stdio { &mut self.env } else { &mut self.headers }
    }
}

fn pretty(v: &Value) -> String {
    serde_json::to_string_pretty(v).unwrap_or_default()
}

/// A delete waiting for its confirm.
pub struct Deleting {
    pub name: String,
    snap: Snapshot,
    pub error: Option<String>,
}

impl Deleting {
    pub fn new(name: &str, file: &std::path::Path) -> Result<Deleting, String> {
        Ok(Deleting { name: name.to_owned(), snap: Snapshot::read(file)?, error: None })
    }

    pub fn path(&self) -> &PathBuf {
        &self.snap.path
    }

    pub fn run(&self) -> Result<(), WriteError> {
        config_write::apply(&self.snap, &Change::Delete(self.name.clone()))
    }

    pub fn reread(&mut self) {
        if let Ok(snap) = Snapshot::read(&self.snap.path) {
            self.snap = snap;
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::targets::tests::temp_dir;

    fn file(name: &str, v: Value) -> PathBuf {
        let p = temp_dir(name).join("config.json");
        std::fs::write(&p, serde_json::to_string_pretty(&v).unwrap()).unwrap();
        p
    }

    fn entry(p: &std::path::Path, name: &str) -> Value {
        Snapshot::read(p).unwrap().entry(name).unwrap().unwrap_or(Value::Null)
    }

    #[test]
    fn the_form_keeps_fields_it_does_not_show() {
        let p = file(
            "editor-keep",
            json!({ "x": { "usage": "info", "url": "https://x/mcp", "headers": { "A": "1" }, "oauth": { "clientId": "c", "extra": 1 }, "cacheTTL": 5 } }),
        );
        let mut e = Editor::edit("x", p.clone()).unwrap();
        assert_eq!((e.kind, e.url.text.as_str(), e.headers.len(), e.raw), (Kind::Http, "https://x/mcp", 1, false));
        e.url = TextEdit::new("https://y/mcp");
        e.headers[0].value = TextEdit::new("2");
        e.oauth.as_mut().unwrap().scope = TextEdit::new("read");
        e.save().unwrap();
        let v = entry(&p, "x");
        assert_eq!(v, json!({ "usage": "info", "url": "https://y/mcp", "headers": { "A": "2" }, "oauth": { "clientId": "c", "extra": 1, "scope": "read" }, "cacheTTL": 5 }));
        let keys: Vec<&String> = v.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["usage", "url", "headers", "oauth", "cacheTTL"], "order kept");
    }

    #[test]
    fn account_and_profiles_survive_a_form_edit_and_json_accepts_them() {
        let profiles = json!({ "codex": { "account": "ro", "oauth": { "clientId": "c" } } });
        let p = file("editor-accounts", json!({ "x": { "url": "https://x/mcp", "account": "work", "profiles": profiles } }));
        let mut e = Editor::edit("x", p.clone()).unwrap();
        assert!(!e.raw, "opens as a form");
        e.url = TextEdit::new("https://y/mcp");
        e.save().unwrap();
        assert_eq!(entry(&p, "x"), json!({ "url": "https://y/mcp", "account": "work", "profiles": profiles }));

        let mut e = Editor::edit("x", p.clone()).unwrap();
        e.toggle_raw();
        e.json = TextEdit::new(r#"{ "url": "https://y/mcp", "account": "a b" }"#);
        assert!(matches!(e.save(), Err(WriteError::Invalid(_))));
        e.json = TextEdit::new(r#"{ "url": "https://y/mcp", "profiles": { "p": { "account": "me@x.com" } } }"#);
        e.save().unwrap();
        assert_eq!(entry(&p, "x")["profiles"]["p"]["account"], "me@x.com");

        let mut e = Editor::edit("x", p).unwrap();
        e.kind = Kind::WebSocket;
        assert_eq!(e.value().unwrap(), json!({ "type": "websocket", "url": "https://y/mcp" }), "only http servers have them");
    }

    #[test]
    fn switching_transport_drops_the_old_transport_fields() {
        let p = file("editor-kind", json!({ "x": { "type": "http", "url": "https://x", "headers": { "A": "1" }, "enabled": true } }));
        let mut e = Editor::edit("x", p.clone()).unwrap();
        e.kind = Kind::Stdio;
        e.command = TextEdit::new("npx");
        e.args = TextEdit::new("-y\n\nserver --flag\n");
        e.add_pair();
        e.env[0] = Pair { key: TextEdit::new("K"), value: TextEdit::new("v") };
        assert_eq!(e.value().unwrap(), json!({ "enabled": true, "command": "npx", "args": ["-y", "server --flag"], "env": { "K": "v" } }));
        e.kind = Kind::WebSocket;
        e.url = TextEdit::new("wss://w");
        assert_eq!(e.value().unwrap(), json!({ "type": "websocket", "url": "wss://w", "enabled": true }));
        e.kind = Kind::Http;
        assert_eq!(e.value().unwrap(), json!({ "type": "http", "url": "wss://w", "headers": { "A": "1" }, "enabled": true }), "a typed http entry keeps its type");
    }

    #[test]
    fn form_rows_and_required_fields_are_checked() {
        let p = file("editor-rows", json!({}));
        let mut e = Editor::add(vec![p.clone()]).unwrap();
        assert_eq!(e.value(), Err("Enter a URL.".into()));
        e.url = TextEdit::new("https://x");
        e.add_pair();
        e.headers[0].value = TextEdit::new("v");
        assert!(e.value().unwrap_err().contains("no name"));
        e.headers[0].key = TextEdit::new("A");
        e.add_pair();
        e.headers[1] = Pair { key: TextEdit::new("A"), value: TextEdit::new("w") };
        assert!(e.value().unwrap_err().contains("set twice"));
        e.remove_pair(1);
        e.add_pair();
        assert_eq!(e.value().unwrap(), json!({ "url": "https://x", "headers": { "A": "v" } }), "blank rows are skipped");
        e.oauth = Some(OAuthFields::default());
        assert!(e.value().unwrap_err().contains("client ID"));
        e.name = TextEdit::new("new");
        e.oauth = None;
        e.save().unwrap();
        assert_eq!(entry(&p, "new"), json!({ "url": "https://x", "headers": { "A": "v" } }));
    }

    #[test]
    fn json_mode_round_trips_and_says_why_it_cannot_go_back() {
        let p = file("editor-json", json!({ "x": { "command": "a", "env": { "N": 1 } }, "y": { "command": "b" } }));
        let mut e = Editor::edit("x", p.clone()).unwrap();
        assert!(e.raw && e.error.as_deref().is_some_and(|m| m.contains("env values must be strings")), "opens as JSON");
        e.json = TextEdit::new(r#"{ "command": "a", "args": ["1"] }"#);
        e.toggle_raw();
        assert!(!e.raw && e.error.is_none());
        assert_eq!(e.args.text, "1");
        e.command = TextEdit::new("");
        e.toggle_raw();
        assert!(e.raw, "an empty command still shows as JSON");
        assert!(e.json.text.contains("\"command\": \"\""));
        e.json = TextEdit::new("[1]");
        e.toggle_raw();
        assert!(e.raw && e.error.as_deref().is_some_and(|m| m.contains("JSON object")));
        e.json = TextEdit::new(r#"{ "url": 1 }"#);
        assert!(matches!(e.save(), Err(WriteError::Invalid(m)) if m.contains("Invalid config")));
        e.json = TextEdit::new(r#"{ "url": "https://x", "custom": true }"#);
        e.name = TextEdit::new("z");
        e.save().unwrap();
        let keys: Vec<String> = Snapshot::read(&p).unwrap().object().unwrap().keys().cloned().collect();
        assert_eq!(keys, ["z", "y"], "renamed in place");
        assert_eq!(entry(&p, "z"), json!({ "url": "https://x", "custom": true }));
    }
}
