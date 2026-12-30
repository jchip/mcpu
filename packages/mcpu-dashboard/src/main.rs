//! mcpu dashboard: a desktop app over mcpu's config files, OAuth store and activity log.
//! It runs the mcpu CLI for tools and never depends on the daemon.
//!
//! `cargo run` opens the window. Headless: `cargo run -- --scene tools --snap out.png`
//! renders a fixture scene (`--list-scenes` lists them, `--theme dark` switches theme).

mod activity;
mod cli;
mod config;
mod config_write;
mod editor;
mod fixtures;
mod form;
mod format;
mod net;
mod notify;
mod oauth;
mod probe;
mod scan;
mod search;
mod settings;
mod state;
mod targets;
mod views;

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use rune::{App, AppSpec, Tx, WakeKey, Waker};

use crate::cli::LoginEnvRunner;
use crate::oauth::OAuth;
use crate::oauth::store::Store;
use crate::probe::HttpProber;
use crate::settings::Settings;
use crate::state::{AuthAction, AuthJob, Services, State, Tab};
use crate::targets::Paths;

const POLL_WAKE: WakeKey = WakeKey::new(1);

fn setup(s: &mut State, waker: Waker) {
    s.waker = Some(waker);
}

/// Applies finished jobs and ends "Copied" feedback. About once a second, tails the activity
/// log, re-reads `oauth.json` and the active config files if they changed, and refreshes logins due.
fn poll(s: &mut State, t: f64, tx: &mut Tx) -> bool {
    let mut changed = s.drain();
    changed |= s.expire_copied(t);
    if t >= s.next_poll_at {
        s.next_poll_at = t + 1.0;
        s.poll_activity();
        changed |= s.refresh_auth_if_changed();
        changed |= s.refresh_config_if_changed();
        s.auto_refresh(format::now_ms());
    }
    tx.wake_after_key(POLL_WAKE, Duration::from_secs(1));
    changed
}

fn fixtures(s: &mut State, tab: Tab) {
    *s = State::with_fixtures();
    s.show_tab(tab);
}

fn tool_scene(s: &mut State, server: &str, tool: usize) {
    fixtures(s, Tab::Tools);
    s.refresh_tools(server.to_owned());
    s.select_tool(tool);
}

type Scene = (&'static str, fn(&mut State));

/// Fixture scenes for headless snapshots: `--scene <name>`.
const SCENES: &[Scene] = &[
    ("servers", |s| fixtures(s, Tab::Servers)),
    ("servers-revealed", |s| {
        fixtures(s, Tab::Servers);
        s.reveal = true;
    }),
    ("servers-checking", |s| {
        fixtures(s, Tab::Servers);
        for v in s.probes.values_mut() {
            *v = None;
        }
    }),
    ("servers-login", |s| {
        fixtures(s, Tab::Servers);
        let key = oauth::store::entry_key("figma", "https://mcp.figma.com/mcp");
        // Authorize URLs are long and have no spaces.
        let url = Some("https://www.figma.com/oauth?response_type=code&client_id=Kp3x9QeN2vLm8RtY5wZaB7&redirect_uri=http%3A%2F%2F127.0.0.1%3A51732%2Fcallback&scope=mcp%3Aconnect&state=c2b7f1e0d94a4a3f8e6b1d2c3a4f5e6d&code_challenge=E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM&code_challenge_method=S256&resource=https%3A%2F%2Fmcp.figma.com%2Fmcp".to_owned());
        s.auth_jobs.insert(key, AuthJob { action: AuthAction::Login, cancel: Arc::new(AtomicBool::new(false)), url, auto: None });
    }),
    ("servers-copied", |s| {
        fixtures(s, Tab::Servers);
        let value = s.loaded.server("atlassian").map(|c| c.target()).unwrap_or_default();
        s.copied = Some(state::Copied { key: "copy-target-atlassian".to_owned(), value, until: f64::INFINITY });
    }),
    ("servers-auto-refresh", |s| {
        fixtures(s, Tab::Servers);
        let key = oauth::store::entry_key("figma", "https://mcp.figma.com/mcp");
        s.refresh_retry.insert(key.clone(), (0, "invalid_grant: refresh token expired".to_owned()));
        s.settings.auto_refresh_servers.insert(key, false);
    }),
    ("servers-accounts", |s| *s = State::with_accounts()),
    ("servers-search", |s| {
        fixtures(s, Tab::Servers);
        s.server_search = rune::TextEdit::new("figma");
    }),
    ("servers-needs-login", |s| {
        fixtures(s, Tab::Servers);
        s.server_filter = Some(state::ServerFilter::NeedsLogin);
    }),
    ("servers-search-empty", |s| {
        fixtures(s, Tab::Servers);
        s.server_search = rune::TextEdit::new("figma");
        s.server_filter = Some(state::ServerFilter::Errors);
    }),
    ("servers-notice", |s| {
        fixtures(s, Tab::Servers);
        s.notice = Some("figma login: invalid_grant: refresh token expired".to_owned());
    }),
    ("servers-unrevoked", |s| {
        fixtures(s, Tab::Servers);
        s.unrevoked = Some("atlassian (ro)".to_owned());
    }),
    ("servers-edit-add", |s| {
        fixtures(s, Tab::Servers);
        s.select_config(3);
        s.open_add();
        if let Some(e) = &mut s.editor {
            e.name = rune::TextEdit::new("github-local");
            e.kind = editor::Kind::Stdio;
            e.command = rune::TextEdit::new("github-mcp-server");
            e.args = rune::TextEdit::new("stdio\n--read-only");
            e.add_pair();
            e.env[0] = editor::Pair { key: rune::TextEdit::new("GITHUB_TOKEN"), value: rune::TextEdit::new("ghp_secretsecret") };
            e.mask(true);
        }
    }),
    ("servers-edit", |s| {
        fixtures(s, Tab::Servers);
        s.open_edit("figma");
    }),
    ("servers-edit-json", |s| {
        fixtures(s, Tab::Servers);
        s.open_edit("github");
        if let Some(e) = &mut s.editor {
            e.toggle_raw();
        }
    }),
    ("servers-edit-error", |s| {
        fixtures(s, Tab::Servers);
        s.open_edit("linear");
        if let Some(e) = &mut s.editor {
            e.toggle_raw();
            e.json = rune::TextEdit::new("{\n  \"url\": 42\n}");
        }
        s.save_editor();
    }),
    ("servers-delete", |s| {
        fixtures(s, Tab::Servers);
        s.ask_delete("atlassian");
    }),
    ("tools", |s| {
        tool_scene(s, "filesystem", 0);
        if let Some(form) = &mut s.form {
            form.fields[0].edit = rune::TextEdit::new("/tmp/notes.txt");
        }
        s.execute();
    }),
    ("tools-running", |s| {
        tool_scene(s, "filesystem", 0);
        let _ = s.limit();
        s.running = true;
    }),
    ("tools-timeout", |s| {
        tool_scene(s, "filesystem", 0);
        s.result = Some(Err(cli::Fail::TimedOut(s.settings.tool_timeout())));
    }),
    ("tools-cancelled", |s| {
        tool_scene(s, "filesystem", 0);
        s.result = Some(Err(cli::Fail::Cancelled));
    }),
    ("tools-listing", |s| {
        fixtures(s, Tab::Tools);
        s.tool_server = Some("filesystem".to_owned());
        let _ = s.limit();
    }),
    ("tools-json", |s| tool_scene(s, "filesystem", 1)),
    ("tools-markdown", |s| {
        tool_scene(s, "linear", 0);
        if let Some(form) = &mut s.form {
            form.fields[0].edit = rune::TextEdit::new("ENG");
        }
        s.execute();
    }),
    ("tools-code", |s| tool_scene(s, "internal-api", 0)),
    ("tools-code-execute", |s| tool_scene(s, "internal-api", 1)),
    ("tools-jira-form", |s| tool_scene(s, "atlassian", 0)),
    ("tools-jira-form-filled", |s| {
        tool_scene(s, "atlassian", 0);
        if let Some(form) = &mut s.form {
            form.json = rune::TextEdit::new(fixtures::JIRA_PARAMS);
        }
    }),
    ("tools-multiline", |s| {
        tool_scene(s, "linear", 0);
        if let Some(form) = &mut s.form {
            form.fields[0].edit = rune::TextEdit::new("## Notes\n\n- one\n- two");
        }
    }),
    ("tools-jira-missing", |s| {
        tool_scene(s, "atlassian", 0);
        s.execute();
    }),
    ("tools-json-note", |s| {
        tool_scene(s, "filesystem", 0);
        if let Some(form) = &mut s.form {
            form.toggle_raw();
            form.json = rune::TextEdit::new(r#"{ "path": "/tmp/notes.txt", "head": [1, 2] }"#);
            form.toggle_raw();
        }
    }),
    ("tools-error", |s| {
        fixtures(s, Tab::Tools);
        s.refresh_tools("github".to_owned());
    }),
    ("tools-search", |s| {
        tool_scene(s, "filesystem", 1);
        s.tool_search = rune::TextEdit::new("search");
    }),
    ("tools-search-empty", |s| {
        tool_scene(s, "filesystem", 0);
        s.tool_search = rune::TextEdit::new("issues");
    }),
    ("activity", |s| fixtures(s, Tab::Activity)),
    ("activity-errors", |s| {
        fixtures(s, Tab::Activity);
        s.filter_kind = Some("error".to_owned());
    }),
    ("activity-search", |s| {
        fixtures(s, Tab::Activity);
        s.filter_server = Some("filesystem".to_owned());
        s.activity_search = rune::TextEdit::new("read_file");
    }),
    ("activity-search-empty", |s| {
        fixtures(s, Tab::Activity);
        s.activity_search = rune::TextEdit::new("nothing like this");
    }),
    ("configs-project", |s| {
        fixtures(s, Tab::Servers);
        s.select_config(3);
    }),
    ("configs-add-error", |s| {
        fixtures(s, Tab::Servers);
        s.add_edit = rune::TextEdit::new("~/dev/notes");
        s.add_typed_path();
    }),
    ("settings", |s| {
        fixtures(s, Tab::Settings);
        s.select_config(3);
    }),
    ("nav-expanded", |s| {
        fixtures(s, Tab::Tools);
        s.select_config(1);
    }),
    ("nav-group-collapsed", |s| {
        fixtures(s, Tab::Servers);
        s.toggle_group("projects");
    }),
    ("nav-rail", |s| {
        fixtures(s, Tab::Activity);
        s.toggle_sidebar();
    }),
];

/// Loads settings. A broken settings file is reported and left untouched: nothing is saved.
fn new_state() -> State {
    let paths = Paths::from_env();
    let file = paths.settings_file();
    let (settings, path, notice) = match Settings::load(&file, &paths) {
        Ok(settings) => (settings, Some(file), None),
        Err(e) => (Settings::defaults(&paths), None, Some(format!("Settings not loaded, changes will not be saved: {e}"))),
    };
    let services = Services {
        runner: Box::new(LoginEnvRunner::default()),
        auth: Box::new(OAuth::new(Store::new(&paths.config_home))),
        prober: Box::new(HttpProber::new()),
        open: Box::new(oauth::open_browser),
    };
    let mut s = State::new(services, paths, settings, path);
    s.notice = notice;
    s
}

fn main() {
    // Dock and app-switcher icon; a headless run ignores it.
    if let Err(e) = rune::set_app_icon(include_bytes!("../assets/icon-512.png").as_slice()) {
        eprintln!("mcpu-dashboard: app icon: {e}");
    }
    let spec = AppSpec {
        scenes: SCENES,
        setup: Some(setup),
        poll: Some(poll),
        min_size: Some((900.0, 560.0)),
        ..AppSpec::without_init("mcpu dashboard", (1180.0, 760.0), views::view)
    };
    let app = App::new(spec);
    let handle = app.handle();
    app.init(new_state)
        // The folder scan starts after the first frame.
        .on_ready(move |_| handle.update(|s, _| s.rescan()))
        .run();
}
