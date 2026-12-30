//! A fixture home for tests and headless scenes: real config, OAuth and activity files in the
//! temp dir, plus a fake mcpu CLI and fake OAuth.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use serde_json::json;

use crate::cli::{Fail, Limit, Output, Runner};
use crate::format::{iso, now_ms};
use crate::oauth::store::account_key;
use crate::oauth::{Auth, LoginReq};
use crate::probe::{Probe, Prober};
use crate::settings::Settings;
use crate::state::{Services, State};
use crate::targets::{Paths, Target, normalize};

pub const CALL_OUTPUT: &str = "hello from /tmp/notes.txt";

const USER_CONFIG: &str = r#"{
  "filesystem": { "command": "npx", "args": ["-y", "@modelcontextprotocol/server-filesystem", "/tmp"] },
  "github": { "command": "github-mcp-server", "args": ["stdio"], "env": { "GITHUB_TOKEN": "ghp_secretsecret" } },
  "linear": { "url": "https://mcp.linear.app/mcp" },
  "internal-api": { "url": "https://mcp.internal.example/mcp", "headers": { "Authorization": "Bearer abc.def" } },
  "figma": { "url": "https://mcp.figma.com/mcp", "oauth": { "clientId": "figma-app", "scope": "files:read" } },
  "events": { "type": "websocket", "url": "wss://events.example/mcp" },
  "figma-desktop": { "url": "http://127.0.0.1:3845/mcp" },
  "notion": { "url": "https://mcp.notion.com/mcp" },
  "staging": { "url": "https://mcp.staging.example/mcp" },
  "atlassian": { "url": "https://mcp.atlassian.com/v1/mcp" }
}"#;

const ACCOUNTS_CONFIG: &str = r#"{
  "atlassian": {
    "url": "https://mcp.atlassian.com/v1/mcp",
    "account": "work",
    "profiles": {
      "codex": { "account": "ro", "oauth": { "clientId": "ro-app", "scope": "read" } },
      "ci": { "account": "ro" },
      "bot": { "account": "bot" }
    }
  },
  "notion": { "url": "https://mcp.notion.com/mcp" }
}"#;

/// Writes through a temp file, so parallel tests never see a torn file.
fn put(path: &Path, text: &str) {
    let _ = std::fs::create_dir_all(path.parent().unwrap_or(Path::new("/")));
    let tmp = path.with_extension(format!("{}.{:?}.tmp", std::process::id(), std::thread::current().id()).replace(['(', ')'], ""));
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

/// A small home in the temp dir: a user config, projects under `~/dev`, a standalone
/// config file, an OAuth store and an activity log. Safe to call again.
pub fn config_tree() -> Paths {
    let home = std::env::temp_dir().join("mcpu-dash-fixture").join("home");
    let files = [
        (".config/mcpu/config.json", USER_CONFIG),
        ("dev/api/.config/mcpu/config.json", r#"{ "api-db": { "command": "pg-mcp", "env": { "PGPASSWORD": "hunter2" } } }"#),
        ("dev/web/.config/mcpu/config.json", r#"{ "web-preview": { "url": "http://localhost:5173/mcp" }, }"#),
        ("dev/web/.config/mcpu/config.local.json", r#"{ "web-preview": { "url": "http://127.0.0.1:5173/mcp" }, "github": { "command": "github-mcp-server", "enabled": false } }"#),
        ("dev/infra/tools/.config/mcpu/config.local.json", r#"{ "terraform": { "command": "tf-mcp" } }"#),
        ("dev/web/node_modules/pkg/.config/mcpu/config.json", "{}"),
        ("dev/notes/README.md", "# notes"),
        ("work/mcpu-ci.json", r#"{ "ci-runner": { "command": "./bin/ci-mcp" } }"#),
    ];
    for (f, body) in files {
        put(&home.join(f), body);
    }
    let home = normalize(&home);
    let paths = Paths::for_home(home);
    write_store(&paths);
    write_activity(&paths);
    paths
}

fn write_store(paths: &Paths) {
    let soon = iso(now_ms() + 3 * 3_600_000);
    let past = iso(now_ms() - 600_000);
    let meta = json!({
        "version": 1,
        "servers": {
            "linear@https://mcp.linear.app/mcp": {
                "server": "linear", "serverUrl": "https://mcp.linear.app/mcp", "issuer": "https://mcp.linear.app",
                "clientId": "https://mcpu.pages.dev/oauth/client.json", "redirectUri": "http://127.0.0.1:47613/callback",
                "scope": "read write", "tokenEndpointAuthMethod": "none", "loggedIn": true, "tokensExpireAt": soon, "updatedAt": past
            },
            "notion@https://mcp.notion.example/old": {
                "server": "notion", "serverUrl": "https://mcp.notion.example/old", "loggedIn": true, "tokensExpireAt": soon, "updatedAt": past
            },
            "figma@https://mcp.figma.com/mcp": {
                "server": "figma", "serverUrl": "https://mcp.figma.com/mcp", "issuer": "https://www.figma.com",
                "clientId": "figma-app", "scope": "files:read", "loggedIn": true, "tokensExpireAt": past, "updatedAt": past
            }
        }
    });
    put(&paths.config_home.join("mcpu/oauth.json"), &serde_json::to_string_pretty(&meta).unwrap_or_default());
}

fn write_activity(paths: &Paths) {
    let now = now_ms();
    let line = |ago: u64, v: serde_json::Value| {
        let mut v = v;
        v["ts"] = (now - ago).into();
        v["pid"] = 4242.into();
        v["cwd"] = "/Users/me/dev/web".into();
        v.to_string()
    };
    let lines = [
        line(3_720_000, json!({ "type": "connect", "server": "filesystem" })),
        line(600_000, json!({ "type": "connect", "server": "linear" })),
        line(95_000, json!({ "type": "call", "server": "linear", "tool": "list_issues", "durationMs": 412, "ok": true })),
        line(60_000, json!({ "type": "stderr", "server": "filesystem", "message": "Warning: watching /tmp" })),
        line(4_000, json!({ "type": "error", "server": "filesystem", "tool": "read_file", "durationMs": 8, "ok": false, "message": "ENOENT: no such file" })),
        line(3_000, json!({ "type": "call", "server": "filesystem", "tool": "read_file", "durationMs": 6, "ok": true })),
    ];
    put(&paths.mcpu_state_dir().join(crate::activity::FILE), &(lines.join("\n") + "\n"));
}

/// Fixture settings: scan `~/dev`, with a config file in the recent list.
pub fn settings(paths: &Paths) -> Settings {
    Settings { scan_folders: vec![paths.home.join("dev")], recent: vec![Target::File(paths.home.join("work/mcpu-ci.json"))], ..Settings::default() }
}

/// A Markdown tool doc, as servers write them.
const LIST_ISSUES_DOC: &str = "## List issues

Lists issues in a team, newest first.

- Filter by `team` key
- Use **limit** to cap the count

See [the docs](https://linear.app/docs/mcp) or [a local file](file:///etc/hosts).

```json
{ \"team\": \"ENG\", \"limit\": 5 }
```";

/// What `mcpu call linear list_issues` prints: JSON.
const ISSUES_OUTPUT: &str = r#"{"issues":[{"id":"ENG-12","title":"Fix login","done":false,"points":3},{"id":"ENG-9","title":"Docs","done":true,"points":null}]}"#;

/// Parameters for Atlassian's `editJiraIssue`, as typed in the JSON box: nested fields,
/// a multi-line Markdown body and a string full of shell and CLI syntax.
pub const JIRA_PARAMS: &str = r###"{
  "cloudId": "acme",
  "issueIdOrKey": "EXP-123",
  "fields": [
    { "id": "labels", "value": ["a", "b"] },
    { "id": "customfield_10004", "value": 1 },
    { "name": "Description", "value": "## Summary\n\n- one\n- two\n\n```sh\necho hi\n```" },
    { "name": "Summary", "value": "Say \"hi\" to $USER: a=b, c,d \\ 🚀" }
  ],
  "contentFormat": "markdown"
}"###;

/// Plays `mcpu info` and `mcpu call` for the fixture servers.
pub struct FakeCli;

fn tools_json(server: &str) -> serde_json::Value {
    match server {
        "filesystem" => json!([
            {
                "name": "read_file",
                "description": "Read the complete contents of a file.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "File to read" },
                        "head": { "type": "integer", "description": "Only the first N lines" },
                        "encoding": { "enum": ["utf8", "base64"], "default": "utf8" },
                        "follow_links": { "type": "boolean" }
                    },
                    "required": ["path"]
                }
            },
            {
                "name": "search_files",
                "description": "Recursively search for files matching a pattern.",
                "inputSchema": {
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "pattern": { "type": "string" },
                        "excludePatterns": { "type": "array", "items": { "type": "string" } }
                    },
                    "required": ["path", "pattern"]
                }
            }
        ]),
        "linear" => json!([{
            "name": "list_issues",
            "description": LIST_ISSUES_DOC,
            "inputSchema": {
                "type": "object",
                "properties": {
                    "team": { "type": "string", "description": "Team key, such as `ENG`" },
                    "limit": { "type": "integer", "description": "At most **50**" }
                },
                "required": ["team"]
            }
        }]),
        "internal-api" => {
            // Cloudflare's docs: sample code without fences.
            let docs: serde_json::Value = serde_json::from_str(include_str!("../tests/fixtures/cf-docs.json")).unwrap_or_default();
            let schema = json!({ "type": "object", "properties": { "code": { "type": "string" } }, "required": ["code"] });
            json!(["search", "execute"].map(|name| json!({ "name": name, "description": docs[name], "inputSchema": schema })))
        }
        // Atlassian's real schema: an object, an array of objects, enums and an integer.
        "atlassian" => json!([serde_json::from_str::<serde_json::Value>(include_str!("../tests/fixtures/atl-editJiraIssue.json")).unwrap_or_default()]),
        _ => json!({ "name": "ping", "description": "Check the server answers.", "inputSchema": { "type": "object" } }),
    }
}

impl Runner for FakeCli {
    fn run(&self, _: &Path, args: &[String], _: &Path, _: &Limit, _: bool) -> Result<Output, Fail> {
        let cmd = args.iter().position(|a| a == "info" || a == "call").ok_or("unexpected command")?;
        let server = args.get(cmd + 1).map(String::as_str).unwrap_or("");
        if server == "github" {
            return Ok(Output { ok: false, stdout: String::new(), stderr: "Server \"github\" failed to start: spawn github-mcp-server ENOENT\n".into() });
        }
        let stdout = match (args[cmd].as_str(), server) {
            ("info", _) => tools_json(server).to_string(),
            (_, "linear") => format!("{ISSUES_OUTPUT}\n"),
            _ => format!("{CALL_OUTPUT}\n"),
        };
        Ok(Output { ok: true, stdout, stderr: String::new() })
    }
}

/// Logins succeed at once; logouts fail, so error paths show.
pub struct FakeAuth;

impl Auth for FakeAuth {
    fn login(&self, req: &LoginReq, _: &AtomicBool, on_url: &mut dyn FnMut(&str)) -> Result<(), String> {
        on_url(&format!("https://auth.example/authorize?client_id={}", req.server));
        Ok(())
    }
    fn refresh(&self, _: &LoginReq) -> Result<(), String> {
        Ok(())
    }
    fn logout(&self, _: &LoginReq) -> Result<bool, String> {
        Err("fixture logout failed".into())
    }
}

/// Probe answers by host: the desktop app is open, staging is down, others take OAuth.
pub struct FakeProber;

impl Prober for FakeProber {
    fn probe(&self, url: &str) -> Probe {
        if url.contains("127.0.0.1:3845") {
            Probe::Open
        } else if url.contains("staging") {
            Probe::Unreachable(format!("{url}: connection refused"))
        } else {
            Probe::Login { metadata: None }
        }
    }
}

impl State {
    /// The fixture home with fakes; jobs run inline so a headless frame shows data.
    pub fn with_fixtures() -> State {
        State::with_runner(Box::new(FakeCli))
    }

    /// Like the fixture home, with one server that has several accounts: `work` logged in,
    /// `ro` expired and also left under an old URL, `bot` logged out, and `old` no longer used.
    pub fn with_accounts() -> State {
        let paths = Paths::for_home(normalize(&std::env::temp_dir().join("mcpu-dash-fixture").join("accounts")));
        put(&paths.user_config(), ACCOUNTS_CONFIG);
        let url = "https://mcp.atlassian.com/v1/mcp";
        let entry = |url: &str, account: &str, expires_in_min: i64| {
            let expires = iso(now_ms().saturating_add_signed(expires_in_min * 60_000));
            (account_key("atlassian", url, Some(account)), json!({ "server": "atlassian", "serverUrl": url, "account": account, "loggedIn": true, "tokensExpireAt": expires, "updatedAt": expires }))
        };
        let servers: serde_json::Map<_, _> =
            [entry(url, "work", 180), entry(url, "ro", -10), entry("https://mcp.atlassian.example/old", "ro", 180), entry(url, "old", 180)].into_iter().collect();
        put(&paths.config_home.join("mcpu/oauth.json"), &json!({ "version": 1, "servers": servers }).to_string());
        let services = Services { runner: Box::new(FakeCli), auth: Box::new(FakeAuth), prober: Box::new(FakeProber), open: Box::new(|_| Ok(())) };
        let mut s = State::new(services, paths, Settings::default(), None);
        s.run_inline();
        s
    }

    /// A home of its own with the fixture fakes and `config` as the user config, for tests
    /// that write config files.
    #[cfg(test)]
    pub fn in_home(name: &str, config: &str) -> State {
        let home = crate::targets::tests::temp_dir(name);
        let paths = Paths::for_home(home);
        put(&paths.user_config(), config);
        let services = Services { runner: Box::new(FakeCli), auth: Box::new(FakeAuth), prober: Box::new(FakeProber), open: Box::new(|_| Ok(())) };
        let mut s = State::new(services, paths, Settings::default(), None);
        s.run_inline();
        s
    }

    /// The fixture home with another process runner.
    pub fn with_runner(runner: Box<dyn Runner>) -> State {
        let paths = config_tree();
        let settings = settings(&paths);
        let mut s = State::new(Services { runner, auth: Box::new(FakeAuth), prober: Box::new(FakeProber), open: Box::new(|_| Ok(())) }, paths, settings, None);
        s.run_inline();
        s.mcpu = Some(PathBuf::from("/usr/local/bin/mcpu"));
        s.rescan();
        s.poll_activity();
        s
    }
}
