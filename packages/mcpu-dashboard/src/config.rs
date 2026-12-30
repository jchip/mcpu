//! mcpu server config: reads a target's config files and merges them the way the CLI does
//! (`packages/mcpu-cli/src/config.ts` and `types.ts`).

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde_json::{Map, Value};

/// Top-level keys that are settings, not servers.
const GLOBAL_KEYS: [&str; 7] =
    ["autoSaveResponse", "execEnabled", "collapseOptionals", "autoDetectContext", "contextKeywords", "workspaceDir", "autoDetectWorkspaceDir"];

/// Whether a top-level config key is a setting rather than a server.
pub fn is_global_key(key: &str) -> bool {
    GLOBAL_KEYS.contains(&key)
}

/// Headers that already carry credentials. Servers with one get no OAuth, as in the CLI.
const CREDENTIAL_HEADERS: [&str; 7] = ["authorization", "proxy-authorization", "cookie", "x-api-key", "api-key", "x-auth-token", "x-access-token"];

#[derive(Clone, Debug, Default, PartialEq)]
pub struct OAuthConfig {
    pub client_id: String,
    pub client_secret: Option<String>,
    pub scope: Option<String>,
    pub redirect_uri: Option<String>,
    pub token_endpoint_auth_method: Option<String>,
}

/// A named choice of account for a server.
#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    pub name: String,
    /// `None` is the default account.
    pub account: Option<String>,
    /// Replaces the server's whole `oauth` when set.
    pub oauth: Option<OAuthConfig>,
}

/// One login a server can have: its own account, or another one its profiles use.
#[derive(Clone, Debug, PartialEq)]
pub struct Login<'a> {
    pub url: &'a str,
    /// `None` is the default account.
    pub account: Option<&'a str>,
    pub oauth: Option<&'a OAuthConfig>,
    /// The profiles that use this account, in file order.
    pub profiles: Vec<&'a str>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Transport {
    Stdio { command: String, args: Vec<String>, env: BTreeMap<String, String> },
    Http { url: String, headers: BTreeMap<String, String>, oauth: Option<OAuthConfig>, account: Option<String>, profiles: Vec<Profile> },
    WebSocket { url: String },
}

#[derive(Clone, Debug, PartialEq)]
pub struct ServerConfig {
    pub name: String,
    pub transport: Transport,
    /// The file the winning entry came from.
    pub source: PathBuf,
}

impl ServerConfig {
    pub fn kind(&self) -> &'static str {
        match self.transport {
            Transport::Stdio { .. } => "stdio",
            Transport::Http { .. } => "http",
            Transport::WebSocket { .. } => "websocket",
        }
    }

    /// The command line, or the URL.
    pub fn target(&self) -> String {
        match &self.transport {
            Transport::Stdio { command, args, .. } => std::iter::once(command).chain(args).cloned().collect::<Vec<_>>().join(" "),
            Transport::Http { url, .. } | Transport::WebSocket { url } => url.clone(),
        }
    }

    /// URL and OAuth config of an HTTP server that can log in: one without a credential header.
    pub fn oauth_target(&self) -> Option<(&str, Option<&OAuthConfig>)> {
        match &self.transport {
            Transport::Http { url, headers, oauth, .. } if !has_credential_header(headers) => Some((url, oauth.as_ref())),
            _ => None,
        }
    }

    /// The logins of a server that can log in, one per account: its own first, then its
    /// profiles' in file order. The first use of an account decides its `oauth`.
    pub fn logins(&self) -> Vec<Login<'_>> {
        let (Some((url, oauth)), Transport::Http { account, profiles, .. }) = (self.oauth_target(), &self.transport) else {
            return Vec::new();
        };
        let mut out = vec![Login { url, account: account.as_deref(), oauth, profiles: Vec::new() }];
        for p in profiles {
            match out.iter_mut().find(|l| l.account == p.account.as_deref()) {
                Some(login) => login.profiles.push(&p.name),
                None => out.push(Login { url, account: p.account.as_deref(), oauth: p.oauth.as_ref().or(oauth), profiles: vec![&p.name] }),
            }
        }
        out
    }
}

pub fn has_credential_header(headers: &BTreeMap<String, String>) -> bool {
    headers.keys().any(|k| CREDENTIAL_HEADERS.contains(&k.to_ascii_lowercase().as_str()))
}

/// The merged servers of a target, plus the files that failed to load.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Loaded {
    /// In the CLI's order: first seen first; a higher-priority file replaces an entry in place.
    pub servers: Vec<ServerConfig>,
    /// Highest priority first.
    pub errors: Vec<(PathBuf, String)>,
}

impl Loaded {
    pub fn server(&self, name: &str) -> Option<&ServerConfig> {
        self.servers.iter().find(|s| s.name == name)
    }

    /// The servers sorted by [`name_order`], for display.
    pub fn by_name(&self) -> Vec<&ServerConfig> {
        let mut out: Vec<&ServerConfig> = self.servers.iter().collect();
        out.sort_by(|a, b| name_order(&a.name, &b.name));
        out
    }
}

/// Server names ignoring case, with exact names breaking ties.
pub fn name_order(a: &str, b: &str) -> std::cmp::Ordering {
    a.to_lowercase().cmp(&b.to_lowercase()).then_with(|| a.cmp(b))
}

/// Loads `sources` (highest priority first). A file that fails to parse or validate adds
/// nothing, like the CLI, and is reported in `errors`.
pub fn load(sources: &[PathBuf]) -> Loaded {
    let mut out = Loaded::default();
    for path in sources.iter().rev() {
        let parsed = std::fs::read_to_string(path).map_err(|e| e.to_string()).and_then(|text| parse(&text));
        match parsed {
            Err(e) => out.errors.push((path.clone(), e)),
            Ok(entries) => {
                for (name, transport) in entries {
                    // `enabled: false` skips the entry; a lower-priority one stays.
                    let Some(transport) = transport else { continue };
                    let server = ServerConfig { name, transport, source: path.clone() };
                    match out.servers.iter_mut().find(|s| s.name == server.name) {
                        Some(slot) => *slot = server,
                        None => out.servers.push(server),
                    }
                }
            }
        }
    }
    out.errors.reverse();
    out
}

/// One file's servers in file order. `None` marks a disabled server.
pub fn parse(text: &str) -> Result<Vec<(String, Option<Transport>)>, String> {
    let data: Value = serde_json::from_str(text).map_err(|e| e.to_string())?;
    let Value::Object(map) = data else {
        return Err(format!("expected object, got {}", type_name(&data)));
    };
    let mut out = Vec::new();
    let mut errors = Vec::new();
    for (name, value) in map.iter().filter(|(k, _)| !is_global_key(k)) {
        match server(value) {
            Some(t) => out.push((name.clone(), (value.get("enabled") != Some(&Value::Bool(false))).then_some(t))),
            None => errors.push(format!("Server \"{name}\": Invalid config - must have either 'command' (stdio) or 'url' (http/websocket)")),
        }
    }
    if errors.is_empty() { Ok(out) } else { Err(errors.join("\n")) }
}

fn type_name(v: &Value) -> &'static str {
    match v {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(_) => "number",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

/// Checks an optional field: absent passes, present must satisfy `ok`.
fn opt(m: &Map<String, Value>, key: &str, ok: impl Fn(&Value) -> bool) -> bool {
    m.get(key).is_none_or(ok)
}

fn string_map(v: &Value) -> Option<BTreeMap<String, String>> {
    v.as_object()?.iter().map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned()))).collect()
}

fn string_list(v: &Value) -> Option<Vec<String>> {
    v.as_array()?.iter().map(|v| v.as_str().map(str::to_owned)).collect()
}

/// `Some(None)` when absent, `None` when present but not a string.
fn opt_str(m: &Map<String, Value>, key: &str) -> Option<Option<String>> {
    match m.get(key) {
        None => Some(None),
        Some(v) => v.as_str().map(|s| Some(s.to_owned())),
    }
}

/// The CLI's union of websocket, http, then stdio schemas. Unknown keys are ignored.
fn server(v: &Value) -> Option<Transport> {
    let m = v.as_object()?;
    let common = opt(m, "enabled", Value::is_boolean)
        && opt(m, "cacheTTL", Value::is_number)
        && opt(m, "requestTimeout", Value::is_number)
        && opt(m, "usage", |u| matches!(u.as_str(), Some("tools" | "info" | "infoc")))
        && opt(m, "argsPassThru", Value::is_object)
        && opt(m, "autoDetectContext", Value::is_boolean)
        && opt(m, "contextKeywords", Value::is_object);
    if !common {
        return None;
    }
    let url = m.get("url").and_then(Value::as_str);
    let kind = m.get("type");
    if let (Some(url), Some("websocket")) = (url, kind.and_then(Value::as_str)) {
        return Some(Transport::WebSocket { url: url.to_owned() });
    }
    if let Some(url) = url
        && kind.is_none_or(|t| t == "http")
        && let Some(headers) = m.get("headers").map_or(Some(BTreeMap::new()), string_map)
        && let Some(oauth) = m.get("oauth").map_or(Some(None), |o| oauth(o).map(Some))
        && let Some(account) = m.get("account").map_or(Some(None), account)
        && let Some(profiles) = m.get("profiles").map_or(Some(Vec::new()), profiles)
    {
        return Some(Transport::Http { url: url.to_owned(), headers, oauth, account, profiles });
    }
    let command = m.get("command")?.as_str()?;
    let args = m.get("args").map_or(Some(Vec::new()), string_list)?;
    let env = m.get("env").map_or(Some(BTreeMap::new()), string_map)?;
    if !opt(m, "extraArgs", |v| string_list(v).is_some()) {
        return None;
    }
    Some(Transport::Stdio { command: command.to_owned(), args, env })
}

/// An account or profile name: `^[A-Za-z0-9._@+-]{1,64}$`.
fn is_name(s: &str) -> bool {
    (1..=64).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b"._@+-".contains(&b))
}

/// `Some(None)` for `default`, `None` when invalid.
fn account(v: &Value) -> Option<Option<String>> {
    let name = v.as_str().filter(|s| is_name(s))?;
    Some((name != "default").then(|| name.to_owned()))
}

fn profiles(v: &Value) -> Option<Vec<Profile>> {
    let profile = |(name, v): (&String, &Value)| {
        let m = v.as_object().filter(|_| is_name(name))?;
        let oauth = m.get("oauth").map_or(Some(None), |o| oauth(o).map(Some))?;
        Some(Profile { name: name.clone(), account: account(m.get("account")?)?, oauth })
    };
    v.as_object()?.iter().map(profile).collect()
}

fn oauth(v: &Value) -> Option<OAuthConfig> {
    let m = v.as_object()?;
    let method = opt_str(m, "tokenEndpointAuthMethod")?;
    if method.as_deref().is_some_and(|x| !["client_secret_basic", "client_secret_post", "none"].contains(&x)) {
        return None;
    }
    Some(OAuthConfig {
        client_id: m.get("clientId")?.as_str()?.to_owned(),
        client_secret: opt_str(m, "clientSecret")?,
        scope: opt_str(m, "scope")?,
        redirect_uri: opt_str(m, "redirectUri")?,
        token_endpoint_auth_method: method,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::targets::tests::temp_dir;

    fn names(l: &Loaded) -> Vec<&str> {
        l.servers.iter().map(|s| s.name.as_str()).collect()
    }

    #[test]
    fn recognizes_each_entry_kind() {
        let entries = parse(
            r#"{
                "fs": { "command": "npx", "args": ["-y", "x"], "env": { "K": "v" } },
                "web": { "url": "https://a/mcp", "headers": { "X-Trace": "1" }, "oauth": { "clientId": "abc", "scope": "s" } },
                "typed": { "type": "http", "url": "https://b/mcp" },
                "ws": { "type": "websocket", "url": "wss://c" },
                "off": { "command": "x", "enabled": false },
                "workspaceDir": "/w",
                "execEnabled": false
            }"#,
        )
        .unwrap();
        let names: Vec<&str> = entries.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["fs", "web", "typed", "ws", "off"], "global keys are not servers");
        assert!(matches!(&entries[0].1, Some(Transport::Stdio { command, args, env }) if command == "npx" && args.len() == 2 && env["K"] == "v"));
        let Some(Transport::Http { oauth: Some(o), headers, .. }) = &entries[1].1 else { panic!("web is http") };
        assert_eq!((o.client_id.as_str(), o.scope.as_deref()), ("abc", Some("s")));
        assert_eq!(headers["X-Trace"], "1");
        assert!(matches!(&entries[2].1, Some(Transport::Http { url, .. }) if url == "https://b/mcp"));
        assert_eq!(entries[3].1, Some(Transport::WebSocket { url: "wss://c".into() }));
        assert_eq!(entries[4].1, None, "disabled");
    }

    #[test]
    fn union_order_matches_the_cli() {
        // A type the http schema rejects still passes as stdio when it has a command.
        let e = parse(r#"{ "a": { "type": "websocket", "command": "x" } }"#).unwrap();
        assert!(matches!(e[0].1, Some(Transport::Stdio { .. })));
        assert!(parse(r#"{ "a": { "url": "https://x", "headers": { "h": 1 } } }"#).is_err());
        assert!(parse(r#"{ "a": { "url": "https://x", "oauth": { "scope": "s" } } }"#).is_err(), "oauth needs clientId");
        assert!(parse(r#"{ "a": { "url": "https://x", "oauth": { "clientId": "c", "tokenEndpointAuthMethod": "magic" } } }"#).is_err());
        assert!(parse(r#"{ "a": { "url": "https://x", "type": null } }"#).is_err(), "null is not absent");
    }

    /// The one http server in `entry`, as loaded.
    fn http(entry: &str) -> ServerConfig {
        let (name, transport) = parse(&format!(r#"{{ "s": {entry} }}"#)).unwrap().remove(0);
        ServerConfig { name, transport: transport.unwrap(), source: PathBuf::new() }
    }

    #[test]
    fn accounts_and_profiles_are_checked_like_the_cli() {
        let long = "a".repeat(64);
        for ok in [r#""account": "work""#, r#""account": "a.b_c@d+e-1""#, &format!(r#""account": "{long}""#), r#""profiles": {}"#, r#""profiles": { "p": { "account": "x", "other": 1 } }"#] {
            assert!(parse(&format!(r#"{{ "s": {{ "url": "https://x", {ok} }} }}"#)).is_ok(), "{ok}");
        }
        for bad in [
            r#""account": """#,
            r#""account": "a b""#,
            r#""account": "a\n""#,
            r#""account": "é""#,
            r#""account": null"#,
            &format!(r#""account": "{long}a""#),
            r#""profiles": []"#,
            r#""profiles": { "p": {} }"#,
            r#""profiles": { "p": { "account": "a/b" } }"#,
            r#""profiles": { "p q": { "account": "x" } }"#,
            r#""profiles": { "p": { "account": "x", "oauth": { "scope": "s" } } }"#,
        ] {
            assert!(parse(&format!(r#"{{ "s": {{ "url": "https://x", {bad} }} }}"#)).is_err(), "{bad}");
        }
        assert!(parse(r#"{ "s": { "command": "x", "account": 1 }, "w": { "type": "websocket", "url": "wss://x", "account": 1 } }"#).is_ok(), "only http servers have these fields");
    }

    #[test]
    fn logins_are_one_per_account_with_the_servers_own_first() {
        fn seen(s: &ServerConfig) -> Vec<(Option<&str>, Option<&str>, Vec<&str>)> {
            s.logins().into_iter().map(|l| (l.account, l.oauth.map(|o| o.client_id.as_str()), l.profiles)).collect()
        }
        let plain = http(r#"{ "url": "https://x", "oauth": { "clientId": "own" } }"#);
        assert_eq!(seen(&plain), [(None, Some("own"), vec![])]);
        assert_eq!(http(r#"{ "url": "https://x", "account": "default", "oauth": { "clientId": "own" } }"#), plain, "default means no account");

        let s = http(
            r#"{ "url": "https://x", "account": "work", "oauth": { "clientId": "own" }, "profiles": {
                "z": { "account": "ro", "oauth": { "clientId": "z-app" } },
                "same": { "account": "work", "oauth": { "clientId": "ignored" } },
                "a": { "account": "ro", "oauth": { "clientId": "a-app" } },
                "base": { "account": "default" }
            } }"#,
        );
        assert_eq!(seen(&s), [(Some("work"), Some("own"), vec!["same"]), (Some("ro"), Some("z-app"), vec!["z", "a"]), (None, Some("own"), vec!["base"])]);
        assert!(http(r#"{ "url": "https://x", "headers": { "Cookie": "c" }, "account": "work" }"#).logins().is_empty(), "credential header: no OAuth");
    }

    #[test]
    fn parse_errors_name_the_problem() {
        assert!(parse("{ nope").unwrap_err().contains("key must be a string"));
        assert_eq!(parse("[]").unwrap_err(), "expected object, got array");
        let err = parse(r#"{ "a": { "args": [] }, "b": { "command": 3 }, "ok": { "command": "x" }, "c": { "command": "x", "enabled": "no" } }"#).unwrap_err();
        assert_eq!(err.lines().count(), 3);
        assert!(err.starts_with("Server \"a\": Invalid config - must have either 'command' (stdio) or 'url' (http/websocket)"));
    }

    #[test]
    fn merges_by_priority_and_reports_bad_files() {
        let root = temp_dir("config-merge");
        let write = |name: &str, body: &str| {
            let p = root.join(name);
            std::fs::write(&p, body).unwrap();
            p
        };
        let explicit = write("explicit.json", r#"{ "web": { "url": "https://explicit/mcp" } }"#);
        let local = write("local.json", r#"{ "fs": { "command": "local" }, "off": { "command": "x", "enabled": false } }"#);
        let shared = write("shared.json", "{ broken");
        let user = write(
            "user.json",
            r#"{ "web": { "url": "https://user/mcp" }, "fs": { "command": "user" }, "off": { "command": "user-off" }, "u": { "command": "u" } }"#,
        );

        let l = load(&[explicit.clone(), local.clone(), shared.clone(), user.clone()]);
        assert_eq!(names(&l), ["web", "fs", "off", "u"], "user file order, replaced in place");
        assert!(matches!(&l.servers[0].transport, Transport::Http { url, .. } if url == "https://explicit/mcp"));
        assert_eq!(l.servers[0].source, explicit);
        assert!(matches!(&l.servers[1].transport, Transport::Stdio { command, .. } if command == "local"));
        // Disabling in a higher file does not remove the lower entry: the CLI only skips it.
        assert!(matches!(&l.servers[2].transport, Transport::Stdio { command, .. } if command == "user-off"));
        assert_eq!(l.errors.len(), 1);
        assert_eq!(l.errors[0].0, shared);

        // A file with one invalid server contributes nothing.
        std::fs::write(&local, r#"{ "fs": { "command": "local" }, "bad": {} }"#).unwrap();
        let l = load(&[local, user]);
        assert!(matches!(&l.server("fs").unwrap().transport, Transport::Stdio { command, .. } if command == "user"));
        assert!(l.errors[0].1.contains("\"bad\""));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn by_name_sorts_ignoring_case_with_a_stable_tie_break() {
        let server = |name: &str| ServerConfig { name: name.into(), transport: Transport::WebSocket { url: String::new() }, source: PathBuf::new() };
        let loaded = Loaded { servers: ["slack", "Atlassian", "glean", "atlassian", "Glean"].map(server).to_vec(), errors: Vec::new() };
        let names: Vec<&str> = loaded.by_name().iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["Atlassian", "atlassian", "Glean", "glean", "slack"]);
        assert_eq!(loaded.servers[0].name, "slack", "config order is kept");
    }

    #[test]
    fn credential_headers_disable_oauth() {
        let http = |headers: &[(&str, &str)]| ServerConfig {
            name: "s".into(),
            transport: Transport::Http {
                url: "https://x/mcp".into(),
                headers: headers.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
                oauth: None,
                account: None,
                profiles: Vec::new(),
            },
            source: PathBuf::new(),
        };
        for h in ["Authorization", "proxy-authorization", "COOKIE", "X-Api-Key", "api-key", "x-auth-token", "X-Access-Token"] {
            assert!(http(&[(h, "v")]).oauth_target().is_none(), "{h}");
        }
        assert_eq!(http(&[("X-Trace", "1")]).oauth_target(), Some(("https://x/mcp", None)));
        let ws = ServerConfig { name: "w".into(), transport: Transport::WebSocket { url: "wss://x".into() }, source: PathBuf::new() };
        assert!(ws.oauth_target().is_none(), "only http servers log in");
    }
}
