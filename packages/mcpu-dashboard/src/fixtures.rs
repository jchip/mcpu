//! A fake daemon for tests and headless scenes.

use serde_json::{Value, json};

use crate::api::*;
use crate::discovery::DaemonFile;
use crate::format::now_ms;
use crate::settings::Settings;
use crate::targets::{Paths, Target, normalize};

/// `legacy` plays a daemon that predates `/api/auth` and `/api/activity`.
#[derive(Default)]
pub struct FakeApi {
    pub legacy: bool,
}

/// A small config tree in the temp dir: a home with a user config, projects under
/// `~/dev`, and a standalone config file. Safe to call again.
pub fn config_tree() -> Paths {
    let root = std::env::temp_dir().join("mcpu-dash-fixture");
    let home = root.join("home");
    let files = [
        ".config/mcpu/config.json",
        "dev/api/.config/mcpu/config.json",
        "dev/web/.config/mcpu/config.json",
        "dev/web/.config/mcpu/config.local.json",
        "dev/infra/tools/.config/mcpu/config.local.json",
        "dev/web/node_modules/pkg/.config/mcpu/config.json",
        "dev/notes/README.md",
        "work/mcpu-ci.json",
    ];
    for f in files {
        let path = home.join(f);
        if !path.is_file() {
            let _ = std::fs::create_dir_all(path.parent().unwrap_or(&home));
            let _ = std::fs::write(&path, "{}");
        }
    }
    let home = normalize(&home);
    Paths { config_home: home.join(".config"), home }
}

/// Fixture settings: scan `~/dev`, with a config file in the recent list.
pub fn settings(paths: &Paths) -> Settings {
    Settings { scan_folders: vec![paths.home.join("dev")], recent: vec![Target::File(paths.home.join("work/mcpu-ci.json"))] }
}

pub fn daemons() -> Vec<DaemonFile> {
    vec![
        DaemonFile { pid: 41_200, ppid: 0, port: 51_234, start_time: "2026-12-23T08:00:00.000Z".into() },
        DaemonFile { pid: 41_377, ppid: 39_010, port: 51_290, start_time: "2026-12-23T09:30:00.000Z".into() },
    ]
}

pub fn servers() -> Vec<ServerInfo> {
    vec![
        ServerInfo {
            name: "filesystem".into(),
            kind: "stdio".into(),
            command: Some("npx".into()),
            args: Some(vec!["-y".into(), "@modelcontextprotocol/server-filesystem".into(), "/tmp".into()]),
            ..Default::default()
        },
        ServerInfo {
            name: "github".into(),
            kind: "stdio".into(),
            command: Some("github-mcp-server".into()),
            args: Some(vec!["stdio".into()]),
            env: Some([("GITHUB_TOKEN".to_owned(), "ghp_secretsecret".to_owned())].into()),
            ..Default::default()
        },
        ServerInfo {
            name: "linear".into(),
            kind: "http".into(),
            url: Some("https://mcp.linear.app/mcp".into()),
            ..Default::default()
        },
        ServerInfo {
            name: "internal-api".into(),
            kind: "http".into(),
            url: Some("https://mcp.internal.example/mcp".into()),
            headers: Some([("Authorization".to_owned(), "Bearer abc.def".to_owned())].into()),
            ..Default::default()
        },
    ]
}

pub fn auth() -> Vec<AuthStatus> {
    vec![
        AuthStatus {
            server: "linear".into(),
            url: "https://mcp.linear.app/mcp".into(),
            logged_in: true,
            scope: Some("read write".into()),
            expires_at: Some("2026-12-24T08:00:00.000Z".into()),
            updated_at: Some("2026-12-23T08:00:00.000Z".into()),
        },
        AuthStatus { server: "internal-api".into(), url: "https://mcp.internal.example/mcp".into(), logged_in: false, ..Default::default() },
    ]
}

pub fn connections() -> Vec<Connection> {
    let now = now_ms();
    vec![
        Connection { id: 1, server: "filesystem".into(), status: "connected".into(), connected_at: now - 3_720_000, last_used: now - 4_000, closed_at: None },
        Connection { id: 2, server: "linear".into(), status: "connected".into(), connected_at: now - 600_000, last_used: now - 95_000, closed_at: None },
    ]
}

pub fn tools(server: &str) -> Vec<Tool> {
    match server {
        "filesystem" => vec![
            Tool {
                name: "read_file".into(),
                description: Some("Read the complete contents of a file.".into()),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "path": { "type": "string", "description": "File to read" },
                        "head": { "type": "integer", "description": "Only the first N lines" },
                        "encoding": { "enum": ["utf8", "base64"], "default": "utf8" },
                        "follow_links": { "type": "boolean" }
                    },
                    "required": ["path"]
                }),
            },
            Tool {
                name: "search_files".into(),
                description: Some("Recursively search for files matching a pattern.".into()),
                input_schema: json!({
                    "type": "object",
                    "properties": {
                        "path": { "type": "string" },
                        "pattern": { "type": "string" },
                        "excludePatterns": { "type": "array", "items": { "type": "string" } }
                    },
                    "required": ["path", "pattern"]
                }),
            },
        ],
        _ => vec![Tool { name: "ping".into(), description: Some("Check the server answers.".into()), input_schema: json!({ "type": "object" }) }],
    }
}

pub fn activity() -> ActivityPage {
    let now = now_ms();
    let ev = |seq: u64, ago: u64, kind: &str, server: &str| ActivityEvent { seq, ts: now - ago, kind: kind.into(), server: server.into(), ..Default::default() };
    ActivityPage {
        events: vec![
            ActivityEvent { connection_id: Some(1), ..ev(1, 3_720_000, "connect", "filesystem") },
            ActivityEvent { connection_id: Some(2), ..ev(2, 600_000, "connect", "linear") },
            ActivityEvent { tool: Some("list_issues".into()), duration_ms: Some(412.0), ok: Some(true), ..ev(3, 95_000, "call", "linear") },
            ActivityEvent { message: Some("Warning: watching /tmp".into()), ..ev(4, 60_000, "stderr", "filesystem") },
            ActivityEvent { tool: Some("read_file".into()), duration_ms: Some(8.0), ok: Some(false), message: Some("ENOENT: no such file".into()), ..ev(5, 4_000, "error", "filesystem") },
            ActivityEvent { tool: Some("read_file".into()), duration_ms: Some(6.0), ok: Some(true), ..ev(6, 3_000, "call", "filesystem") },
        ],
        last_seq: 6,
    }
}

pub fn tool_result() -> Value {
    json!({ "content": [{ "type": "text", "text": "hello from /tmp/notes.txt\n" }], "isError": false })
}

impl Api for FakeApi {
    fn daemons(&self) -> Vec<DaemonFile> {
        daemons()
    }
    fn daemon(&self, port: u16) -> ApiResult<DaemonStatus> {
        let d = daemons().into_iter().find(|d| d.port == port).ok_or(ApiError::Transport("connection refused".into()))?;
        Ok(DaemonStatus { pid: d.pid, port, uptime: if d.ppid == 0 { 9_240.0 } else { 3_840.0 } })
    }
    fn servers(&self, _: u16) -> ApiResult<Vec<ServerInfo>> {
        Ok(servers())
    }
    fn auth(&self, _: u16) -> ApiResult<Vec<AuthStatus>> {
        if self.legacy { Err(ApiError::NotAvailable) } else { Ok(auth()) }
    }
    fn login(&self, _: u16, _: &str) -> ApiResult<()> {
        if self.legacy { Err(ApiError::NotAvailable) } else { Ok(()) }
    }
    fn logout(&self, _: u16, _: &str) -> ApiResult<()> {
        if self.legacy { Err(ApiError::NotAvailable) } else { Ok(()) }
    }
    fn connections(&self, _: u16) -> ApiResult<Vec<Connection>> {
        Ok(connections())
    }
    fn connect(&self, _: u16, _: &str) -> ApiResult<()> {
        Ok(())
    }
    fn disconnect(&self, _: u16, _: u64) -> ApiResult<()> {
        Ok(())
    }
    fn tools(&self, _: u16, server: &str) -> ApiResult<Vec<Tool>> {
        if server == "github" {
            return Err(ApiError::Daemon { status: 503, code: "NOT_CONNECTED".into(), message: "Server 'github' is not connected".into() });
        }
        Ok(tools(server))
    }
    fn execute(&self, _: u16, _: &str, _: &str, _: Value) -> ApiResult<Value> {
        Ok(tool_result())
    }
    fn activity(&self, _: u16, after: Option<u64>) -> ApiResult<ActivityPage> {
        if self.legacy {
            return Err(ApiError::NotAvailable);
        }
        let mut page = activity();
        page.events.retain(|e| after.is_none_or(|a| e.seq > a));
        Ok(page)
    }
}
