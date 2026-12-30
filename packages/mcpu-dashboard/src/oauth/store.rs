//! The OAuth store shared with the CLI (`packages/mcpu-cli/src/oauth-store.ts`):
//! `oauth.json` holds non-secret state, `oauth-secrets.json` holds tokens and client secrets.
//! Both are owner-only and rewritten atomically, one entry at a time.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use super::lock::Lock;
use crate::format::{iso, now_ms};

const REFRESH_STALE_MS: u64 = 120_000;
const REFRESH_TIMEOUT: Duration = Duration::from_secs(60);

/// `new URL(u).toString()`; input that does not parse stays as given, like the CLI.
pub fn normalize_url(u: &str) -> String {
    url::Url::parse(u).map_or_else(|_| u.to_owned(), |u| u.to_string())
}

/// Key of a server in both files: `<serverName>@<normalizedUrl>`.
pub fn entry_key(server: &str, url: &str) -> String {
    format!("{server}@{}", normalize_url(url))
}

/// [`entry_key`] of a named account: `<serverName>@<normalizedUrl> <account>`.
/// `None` is the default account, whose key has no suffix.
pub fn account_key(server: &str, url: &str, account: Option<&str>) -> String {
    let key = entry_key(server, url);
    account.map_or_else(|| key.clone(), |a| format!("{key} {a}"))
}

/// One `oauth.json` entry. Field order matches the CLI's writes.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Meta {
    pub server: String,
    pub server_url: String,
    /// The named account; absent for the default one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub issuer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id_issued_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redirect_uri: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_endpoint_auth_method: Option<String>,
    #[serde(default)]
    pub logged_in: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_expire_at: Option<String>,
    #[serde(default)]
    pub updated_at: String,
    /// Fields this version does not know; kept when the entry is rewritten in place.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

/// One `oauth-secrets.json` entry. `tokens` keeps the OAuth wire names as the server sent them.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Secret {
    pub tokens: Map<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_secret: Option<String>,
}

impl Secret {
    pub fn token(&self, name: &str) -> Option<&str> {
        self.tokens.get(name).and_then(Value::as_str)
    }
}

pub struct Store {
    pub dir: PathBuf,
}

impl Store {
    /// The store under `$XDG_CONFIG_HOME/mcpu`.
    pub fn new(config_home: &Path) -> Store {
        Store { dir: config_home.join("mcpu") }
    }

    pub fn meta_path(&self) -> PathBuf {
        self.dir.join("oauth.json")
    }

    pub fn secrets_path(&self) -> PathBuf {
        self.dir.join("oauth-secrets.json")
    }

    /// One lock for both files, shared with the CLI. Held only around a read-modify-write.
    pub fn lock_path(&self) -> PathBuf {
        self.dir.join("oauth.lock")
    }

    /// One login's refresh lock, shared with the CLI: named by the key's SHA-256, first 16 hex chars.
    pub fn refresh_lock_path(&self, key: &str) -> PathBuf {
        let id: String = Sha256::digest(key.as_bytes())[..8].iter().map(|b| format!("{b:02x}")).collect();
        self.dir.join(format!("oauth-refresh-{id}.lock"))
    }

    /// Serializes token changes of one login across processes. May be held across network calls.
    /// Take it before `oauth.lock`, never while holding that one.
    pub fn lock_refresh(&self, key: &str) -> Result<Lock, String> {
        Lock::acquire_with(&self.refresh_lock_path(key), REFRESH_STALE_MS, REFRESH_TIMEOUT)
    }

    /// The raw `servers` section. Reads no secrets.
    fn meta_section(&self) -> Result<Map<String, Value>, String> {
        section(&self.meta_path(), "servers", false)
    }

    fn secrets_section(&self) -> Result<Map<String, Value>, String> {
        section(&self.secrets_path(), "entries", true)
    }

    /// Every `oauth.json` entry by key. Entries with an unexpected shape are skipped.
    pub fn list(&self) -> Result<BTreeMap<String, Meta>, String> {
        Ok(self.meta_section()?.into_iter().filter_map(|(k, v)| Some((k, serde_json::from_value(v).ok()?))).collect())
    }

    pub fn secret(&self, key: &str) -> Result<Option<Secret>, String> {
        Ok(self.secrets_section()?.get(key).and_then(|v| serde_json::from_value(v.clone()).ok()))
    }

    /// One entry's metadata and secret, read under the lock so a writer's update is seen whole.
    pub fn entry(&self, key: &str) -> Result<(Option<Meta>, Option<Secret>), String> {
        let _lock = Lock::acquire(&self.lock_path())?;
        let meta = self.meta_section()?.get(key).and_then(|v| serde_json::from_value(v.clone()).ok());
        Ok((meta, self.secret(key)?))
    }

    /// Saves tokens and client state for one entry: secrets first, then metadata.
    /// `meta.issuer` falls back to the previous entry's, so it is never lost.
    pub fn save(&self, key: &str, mut meta: Meta, mut secret: Secret) -> Result<(), String> {
        // The SDK stamps `issuer` on tokens; the secrets file never carries it.
        secret.tokens.remove("issuer");
        if meta.scope.is_none() {
            meta.scope = secret.token("scope").map(str::to_owned);
        }
        let _lock = Lock::acquire(&self.lock_path())?;
        let mut entries = self.secrets_section()?;
        entries.insert(key.to_owned(), to_value(&secret)?);
        write_json(&self.secrets_path(), &json!({ "version": 1, "entries": entries }))?;

        let mut servers = self.meta_section()?;
        let prev: Option<Meta> = servers.get(key).and_then(|v| serde_json::from_value(v.clone()).ok());
        meta.issuer = meta.issuer.or_else(|| prev.and_then(|p| p.issuer));
        meta.server_url = normalize_url(&meta.server_url);
        meta.logged_in = true;
        meta.updated_at = iso(now_ms());
        servers.insert(key.to_owned(), to_value(&meta)?);
        write_json(&self.meta_path(), &json!({ "version": 1, "servers": servers }))
    }

    /// Logout: deletes the secrets entry, sets `loggedIn` false and drops `tokensExpireAt`.
    /// A client ID whose secret was just deleted is dropped too. Returns the deleted secret.
    pub fn clear(&self, key: &str) -> Result<Option<Secret>, String> {
        let _lock = Lock::acquire(&self.lock_path())?;
        let mut entries = self.secrets_section()?;
        let secret: Option<Secret> = entries.shift_remove(key).and_then(|v| serde_json::from_value(v).ok());
        if secret.is_some() {
            write_json(&self.secrets_path(), &json!({ "version": 1, "entries": entries }))?;
        }
        let mut servers = self.meta_section()?;
        if let Some(Value::Object(meta)) = servers.get_mut(key) {
            meta.insert("loggedIn".into(), Value::Bool(false));
            meta.insert("updatedAt".into(), Value::String(iso(now_ms())));
            meta.shift_remove("tokensExpireAt");
            if secret.as_ref().is_some_and(|s| s.client_secret.is_some()) {
                for k in ["clientId", "clientIdIssuedAt", "tokenEndpointAuthMethod"] {
                    meta.shift_remove(k);
                }
            }
            write_json(&self.meta_path(), &json!({ "version": 1, "servers": servers }))?;
        }
        Ok(secret)
    }

    /// Moves every login of server `old` to `new`, one per saved URL and account, in both files.
    /// A key `new` already has is left alone. Returns the `(old, new)` keys moved.
    pub fn rename(&self, old: &str, new: &str) -> Result<Vec<(String, String)>, String> {
        let _lock = Lock::acquire(&self.lock_path())?;
        let mut servers = self.meta_section()?;
        let mut entries = self.secrets_section()?;
        let prefix = format!("{old}@");
        let mut moved = Vec::new();
        let keys: Vec<String> = servers.keys().chain(entries.keys()).filter(|k| k.starts_with(&prefix)).cloned().collect();
        for key in keys {
            let to = format!("{new}@{}", &key[prefix.len()..]);
            if moved.iter().any(|(k, _)| *k == key) || servers.contains_key(&to) || entries.contains_key(&to) {
                continue;
            }
            if let Some(mut meta) = servers.shift_remove(&key) {
                if let Value::Object(m) = &mut meta {
                    m.insert("server".into(), Value::String(new.to_owned()));
                }
                servers.insert(to.clone(), meta);
            }
            if let Some(secret) = entries.shift_remove(&key) {
                entries.insert(to.clone(), secret);
            }
            moved.push((key, to));
        }
        if !moved.is_empty() {
            write_json(&self.secrets_path(), &json!({ "version": 1, "entries": entries }))?;
            write_json(&self.meta_path(), &json!({ "version": 1, "servers": servers }))?;
        }
        Ok(moved)
    }
}

fn to_value<T: Serialize>(v: &T) -> Result<Value, String> {
    serde_json::to_value(v).map_err(|e| e.to_string())
}

/// A top-level section of a store file. Missing or malformed files read as empty, like the CLI.
/// `owner_only` refuses a file that group or other users can access.
fn section(path: &Path, name: &str, owner_only: bool) -> Result<Map<String, Value>, String> {
    #[cfg(unix)]
    if owner_only && let Ok(md) = std::fs::metadata(path) {
        use std::os::unix::fs::PermissionsExt;
        if md.permissions().mode() & 0o077 != 0 {
            let p = path.display();
            return Err(format!("{p} is readable by other users. Run: chmod 600 {p}"));
        }
    }
    #[cfg(not(unix))]
    let _ = owner_only;
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Map::new()),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    Ok(match serde_json::from_str::<Value>(&text) {
        Ok(Value::Object(mut file)) => match file.shift_remove(name) {
            Some(Value::Object(m)) => m,
            _ => Map::new(),
        },
        _ => Map::new(),
    })
}

/// Writes an owner-only file through a temp file and rename, so readers never see a partial file.
pub fn write_json(path: &Path, value: &Value) -> Result<(), String> {
    let fail = |e: std::io::Error| format!("{}: {e}", path.display());
    let dir = path.parent().unwrap_or(Path::new("."));
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(dir).map_err(fail)?;

    let mut rand = [0u8; 4];
    getrandom::fill(&mut rand).map_err(|e| e.to_string())?;
    let hex: String = rand.iter().map(|b| format!("{b:02x}")).collect();
    let tmp = PathBuf::from(format!("{}.{}.{hex}.tmp", path.display(), std::process::id()));
    let text = serde_json::to_string_pretty(value).map_err(|e| e.to_string())? + "\n";
    let result = (|| {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
        let mut f = opts.open(&tmp)?;
        f.write_all(text.as_bytes())?;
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
    use super::*;
    use crate::targets::tests::temp_dir;

    #[test]
    fn normalizes_urls_like_whatwg() {
        // Expected values come from Node's `new URL(u).toString()`.
        let cases = [
            ("https://Example.COM", "https://example.com/"),
            ("https://a.com:443/x", "https://a.com/x"),
            ("HTTP://A.com:80/", "http://a.com/"),
            ("https://a.com/a/../b/./c", "https://a.com/b/c"),
            ("https://bücher.de/x", "https://xn--bcher-kva.de/x"),
            ("https://a.com/a b?q=1 2#f g", "https://a.com/a%20b?q=1%202#f%20g"),
            ("  https://a.com/x  ", "https://a.com/x"),
            ("https://user:pw@a.com", "https://user:pw@a.com/"),
            ("http://127.0.0.1:3710/mcp", "http://127.0.0.1:3710/mcp"),
            ("http://[::1]:8080", "http://[::1]:8080/"),
            ("https://a.com/x?", "https://a.com/x?"),
            ("https://a.com/x#", "https://a.com/x#"),
            ("https://a.com\\x", "https://a.com/x"),
            ("not a url", "not a url"),
            ("https://a.com/%7euser", "https://a.com/%7euser"),
            ("https://A.com/MCP/", "https://a.com/MCP/"),
        ];
        for (input, want) in cases {
            assert_eq!(normalize_url(input), want, "{input}");
        }
        assert_eq!(entry_key("figma", "https://MCP.figma.com"), "figma@https://mcp.figma.com/");
    }

    #[test]
    fn refresh_lock_name_matches_the_cli() {
        let store = Store::new(Path::new("/x"));
        // printf 'demo@https://mcp.example.com/mcp' | shasum -a 256
        let want = store.dir.join("oauth-refresh-fe2fd13e5b1990c0.lock");
        assert_eq!(store.refresh_lock_path("demo@https://mcp.example.com/mcp"), want);

        let key = account_key("demo", "https://MCP.example.com/mcp", Some("work"));
        assert_eq!(key, "demo@https://mcp.example.com/mcp work");
        assert_eq!(account_key("demo", "https://mcp.example.com/mcp", None), "demo@https://mcp.example.com/mcp");
        // printf 'demo@https://mcp.example.com/mcp work' | shasum -a 256
        assert_eq!(store.refresh_lock_path(&key), store.dir.join("oauth-refresh-b3e4c22f8071f544.lock"));
    }

    fn tokens(access: &str, refresh: Option<&str>) -> Map<String, Value> {
        let mut t = json!({ "access_token": access, "token_type": "Bearer", "expires_in": 3600 }).as_object().unwrap().clone();
        if let Some(r) = refresh {
            t.insert("refresh_token".into(), r.into());
        }
        t
    }

    #[cfg(unix)]
    fn mode(p: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn save_writes_both_files_owner_only_and_merges_per_entry() {
        let root = temp_dir("store-save");
        let store = Store::new(&root);
        // Another writer's entry and an unknown field must survive.
        let other = json!({ "version": 1, "servers": { "other@https://o/": { "server": "other", "serverUrl": "https://o/", "loggedIn": true, "updatedAt": "x" } } });
        write_json(&store.meta_path(), &other).unwrap();

        let key = entry_key("figma", "https://mcp.example.com/mcp");
        let meta = Meta {
            server: "figma".into(),
            server_url: "https://MCP.example.com/mcp".into(),
            issuer: Some("https://auth.example.com".into()),
            client_id: Some("abc".into()),
            token_endpoint_auth_method: Some("client_secret_basic".into()),
            redirect_uri: Some("http://127.0.0.1:47613/callback".into()),
            tokens_expire_at: Some("2026-12-24T00:00:00.000Z".into()),
            ..Default::default()
        };
        let mut t = tokens("at", Some("rt"));
        t.insert("issuer".into(), "https://auth.example.com".into());
        t.insert("scope".into(), "mcp:connect".into());
        store.save(&key, meta, Secret { tokens: t, client_secret: Some("shh".into()) }).unwrap();

        let list = store.list().unwrap();
        assert_eq!(list.len(), 2);
        let m = &list[&key];
        assert!(m.logged_in);
        assert_eq!(m.server_url, "https://mcp.example.com/mcp", "stored normalized");
        assert_eq!(m.scope.as_deref(), Some("mcp:connect"), "scope falls back to the token's");
        assert!(crate::format::parse_iso(&m.updated_at).is_some());
        let s = store.secret(&key).unwrap().unwrap();
        assert_eq!((s.token("refresh_token"), s.client_secret.as_deref()), (Some("rt"), Some("shh")));
        assert!(!s.tokens.contains_key("issuer"), "secrets never carry issuer");
        #[cfg(unix)]
        {
            assert_eq!(mode(&store.meta_path()), 0o600);
            assert_eq!(mode(&store.secrets_path()), 0o600);
            assert_eq!(mode(&store.dir) & 0o077, 0, "dir created owner-only");
        }
        let leftovers: Vec<_> = std::fs::read_dir(&store.dir).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().ends_with(".tmp")).collect();
        assert!(leftovers.is_empty(), "temp files renamed away");

        // A save without issuer keeps the previous one.
        let again = Meta { server: "figma".into(), server_url: "https://mcp.example.com/mcp".into(), ..Default::default() };
        store.save(&key, again, Secret { tokens: tokens("at2", None), client_secret: None }).unwrap();
        assert_eq!(store.list().unwrap()[&key].issuer.as_deref(), Some("https://auth.example.com"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn clear_logs_out_and_drops_confidential_client_ids() {
        let root = temp_dir("store-clear");
        let store = Store::new(&root);
        let meta = |id: &str| Meta {
            server: id.into(),
            server_url: "https://x/".into(),
            client_id: Some(format!("{id}-client")),
            client_id_issued_at: Some(1),
            token_endpoint_auth_method: Some("none".into()),
            tokens_expire_at: Some("2026-12-24T00:00:00.000Z".into()),
            ..Default::default()
        };
        store.save("pub@https://x/", meta("pub"), Secret { tokens: tokens("a", None), client_secret: None }).unwrap();
        store.save("conf@https://x/", meta("conf"), Secret { tokens: tokens("b", None), client_secret: Some("s".into()) }).unwrap();

        assert!(store.clear("pub@https://x/").unwrap().is_some());
        assert!(store.clear("conf@https://x/").unwrap().is_some());
        let list = store.list().unwrap();
        let p = &list["pub@https://x/"];
        assert!(!p.logged_in && p.tokens_expire_at.is_none());
        assert_eq!(p.client_id.as_deref(), Some("pub-client"), "public client stays reusable");
        let c = &list["conf@https://x/"];
        assert_eq!((c.client_id.as_ref(), c.client_id_issued_at, c.token_endpoint_auth_method.as_ref()), (None, None, None));
        assert!(store.secret("pub@https://x/").unwrap().is_none());
        assert!(store.clear("missing@https://x/").unwrap().is_none());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn refuses_a_secrets_file_others_can_read() {
        use std::os::unix::fs::PermissionsExt;
        let root = temp_dir("store-perms");
        let store = Store::new(&root);
        store.save("a@https://x/", Meta { server: "a".into(), server_url: "https://x/".into(), ..Default::default() }, Secret::default()).unwrap();
        std::fs::set_permissions(store.secrets_path(), std::fs::Permissions::from_mode(0o644)).unwrap();
        let err = store.secret("a@https://x/").unwrap_err();
        assert!(err.contains("readable by other users") && err.contains("chmod 600"), "{err}");
        // Failed writes still release the lock.
        assert!(store.save("a@https://x/", Meta::default(), Secret::default()).is_err());
        assert!(store.clear("a@https://x/").is_err());
        assert!(!store.lock_path().exists());
        assert!(store.list().is_ok(), "status reads only oauth.json");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn malformed_files_read_as_empty() {
        let root = temp_dir("store-malformed");
        let store = Store::new(&root);
        assert!(store.list().unwrap().is_empty(), "missing");
        std::fs::create_dir_all(&store.dir).unwrap();
        std::fs::write(store.meta_path(), "{ nope").unwrap();
        assert!(store.list().unwrap().is_empty());
        std::fs::write(store.meta_path(), r#"{ "servers": [] }"#).unwrap();
        assert!(store.list().unwrap().is_empty());
        std::fs::remove_dir_all(&root).unwrap();
    }

    const WRITER_ENV: &str = "MCPU_STORE_WRITER";
    const WRITES: usize = 25;

    /// Child process for the test below: saves one entry over and over. No-op without its env.
    #[test]
    fn cross_process_writer() {
        let Ok(spec) = std::env::var(WRITER_ENV) else { return };
        let (dir, name) = spec.split_once('|').unwrap();
        let store = Store::new(Path::new(dir));
        let key = entry_key(name, "https://x.test/mcp");
        for i in 0..WRITES {
            let meta = Meta { server: name.into(), server_url: "https://x.test/mcp".into(), ..Default::default() };
            store.save(&key, meta, Secret { tokens: tokens(&format!("{name}-{i}"), None), client_secret: None }).unwrap();
        }
    }

    /// CLI (node) and dashboard writers share one store; the lock keeps every entry.
    #[test]
    fn cli_and_dashboard_writers_keep_each_others_entries() {
        let cli_store = Path::new(env!("CARGO_MANIFEST_DIR")).join("../mcpu-cli/src/oauth-store.ts");
        if std::process::Command::new("node").arg("--version").output().is_err() {
            eprintln!("skipped: node not found");
            return;
        }
        let root = temp_dir("store-cross-process");
        let script = format!(
            "const s = await import({:?}); const name = process.argv[1];\n\
             for (let i = 0; i < {WRITES}; i++) await s.saveOAuthData(name, {{ serverUrl: 'https://x.test/mcp', tokens: {{ access_token: `${{name}}-${{i}}`, token_type: 'Bearer' }} }});",
            url::Url::from_file_path(cli_store.canonicalize().unwrap()).unwrap().as_str()
        );
        let exe = std::env::current_exe().unwrap();
        let mut children = Vec::new();
        for i in 0..4 {
            let mut node = std::process::Command::new("node");
            node.args(["--input-type=module", "-e", &script, &format!("cli{i}")]).env("XDG_CONFIG_HOME", &root);
            children.push((format!("cli{i}"), node.spawn().unwrap()));
            let mut rust = std::process::Command::new(&exe);
            rust.args(["oauth::store::tests::cross_process_writer", "--exact", "--quiet"])
                .env(WRITER_ENV, format!("{}|rust{i}", root.display()))
                .stdout(std::process::Stdio::null());
            children.push((format!("rust{i}"), rust.spawn().unwrap()));
        }
        for (name, mut child) in children {
            assert!(child.wait().unwrap().success(), "writer {name} failed");
        }

        let store = Store::new(&root);
        let list = store.list().unwrap();
        for i in 0..4 {
            for name in [format!("cli{i}"), format!("rust{i}")] {
                let key = entry_key(&name, "https://x.test/mcp");
                assert!(list.get(&key).is_some_and(|m| m.logged_in), "metadata for {key}");
                let last = format!("{name}-{}", WRITES - 1);
                assert_eq!(store.secret(&key).unwrap().unwrap().token("access_token"), Some(last.as_str()), "secret for {key}");
            }
        }
        assert_eq!(list.len(), 8);
        assert!(!store.lock_path().exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Files written by the CLI's store (`tests/fixtures/cli-store`) read back here, and a pair
    /// written here has the same shape.
    #[test]
    fn interoperates_with_the_cli_store() {
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/cli-store");
        let root = temp_dir("store-cli");
        let store = Store::new(&root);
        std::fs::create_dir_all(&store.dir).unwrap();
        for f in ["oauth.json", "oauth-secrets.json"] {
            std::fs::copy(fixture.join(f), store.dir.join(f)).unwrap();
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                std::fs::set_permissions(store.dir.join(f), std::fs::Permissions::from_mode(0o600)).unwrap();
            }
        }
        let cli_meta: Value = serde_json::from_str(&std::fs::read_to_string(fixture.join("oauth.json")).unwrap()).unwrap();
        let cli_secrets: Value = serde_json::from_str(&std::fs::read_to_string(fixture.join("oauth-secrets.json")).unwrap()).unwrap();
        let (cli_key, cli_entry) = cli_meta["servers"].as_object().unwrap().iter().next().unwrap();

        let list = store.list().unwrap();
        let m = &list[cli_key];
        assert!(m.logged_in && m.issuer.is_some() && m.client_id.is_some());
        let s = store.secret(cli_key).unwrap().unwrap();
        assert_eq!(s.token("access_token"), cli_secrets["entries"][cli_key]["tokens"]["access_token"].as_str());

        // Re-save the CLI's entry from Rust: same keys, same order.
        let mut again = m.clone();
        again.tokens_expire_at = cli_entry["tokensExpireAt"].as_str().map(str::to_owned);
        store.save(cli_key, again, s).unwrap();
        let ours: Value = serde_json::from_str(&std::fs::read_to_string(store.meta_path()).unwrap()).unwrap();
        let keys = |v: &Value| v.as_object().unwrap().keys().cloned().collect::<Vec<_>>();
        assert_eq!(keys(&ours), keys(&cli_meta));
        assert_eq!(keys(&ours["servers"][cli_key]), keys(cli_entry));
        let ours_s: Value = serde_json::from_str(&std::fs::read_to_string(store.secrets_path()).unwrap()).unwrap();
        assert_eq!(keys(&ours_s), keys(&cli_secrets));
        assert_eq!(keys(&ours_s["entries"][cli_key]), keys(&cli_secrets["entries"][cli_key]));
        assert_eq!(ours_s["entries"][cli_key]["tokens"], cli_secrets["entries"][cli_key]["tokens"]);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn rename_moves_every_login_of_a_server_and_keeps_others() {
        let root = temp_dir("store-rename");
        let store = Store::new(&root);
        let save_as = |server: &str, url: &str, account: Option<&str>, at: &str| {
            let meta = Meta { server: server.into(), server_url: url.into(), account: account.map(str::to_owned), ..Default::default() };
            store.save(&account_key(server, url, account), meta, Secret { tokens: tokens(at, None), client_secret: None }).unwrap();
        };
        let save = |server: &str, url: &str, at: &str| save_as(server, url, None, at);
        save("lin", "https://a.example/mcp", "a");
        save("lin", "https://b.example/mcp", "b");
        save("linear", "https://c.example/mcp", "c");
        save("new", "https://b.example/mcp", "taken");

        let moved = store.rename("lin", "new").unwrap();
        assert_eq!(moved, [(entry_key("lin", "https://a.example/mcp"), entry_key("new", "https://a.example/mcp"))], "a key new already has is skipped");
        let list = store.list().unwrap();
        let a = entry_key("new", "https://a.example/mcp");
        assert_eq!(list[&a].server, "new");
        assert_eq!(store.secret(&a).unwrap().unwrap().token("access_token"), Some("a"));
        assert!(list.contains_key(&entry_key("lin", "https://b.example/mcp")), "the skipped login stays under the old name");
        assert_eq!(store.secret(&entry_key("new", "https://b.example/mcp")).unwrap().unwrap().token("access_token"), Some("taken"));
        assert!(list.contains_key(&entry_key("linear", "https://c.example/mcp")), "a name that only starts with the old one is not moved");
        assert!(store.rename("none", "x").unwrap().is_empty());

        // Each account's login moves too.
        save_as("new", "https://a.example/mcp", Some("work"), "w");
        let moved = store.rename("new", "last").unwrap();
        assert_eq!(moved.len(), 3);
        let work = "last@https://a.example/mcp work";
        let list = store.list().unwrap();
        assert_eq!((list[work].server.as_str(), list[work].account.as_deref()), ("last", Some("work")));
        assert_eq!(store.secret(work).unwrap().unwrap().token("access_token"), Some("w"));

        // Logout keeps the account in the entry; the default account has no field.
        store.clear(work).unwrap();
        let file: Value = serde_json::from_str(&std::fs::read_to_string(store.meta_path()).unwrap()).unwrap();
        assert_eq!((&file["servers"][work]["account"], &file["servers"][work]["loggedIn"]), (&json!("work"), &json!(false)));
        assert!(file["servers"]["last@https://a.example/mcp"].get("account").is_none());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
