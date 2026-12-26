//! Headless view checks against the fixture API.

use rune::{Env, Runtime};

use crate::state::{State, Tab};

fn runtime(state: State) -> Runtime<State> {
    let mut rt = Runtime::new(state, super::view, (1180.0, 760.0), Env { system_dark: false, scale: 1.0 });
    rt.frame(0.0);
    rt
}

fn press(rt: &mut Runtime<State>, key: &str) {
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no element {key}"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
}

#[test]
fn servers_view_shows_oauth_controls_only_where_the_cli_would_log_in() {
    let rt = runtime(State::with_fixtures());
    assert!(rt.find("server-github").is_some());
    assert!(rt.find("auth-linear").is_some(), "logged in: log out");
    assert!(rt.find("auth-figma").is_some() && rt.find("refresh-figma").is_some(), "expired: refresh");
    assert!(rt.find("auth-internal-api").is_none(), "credential header");
    assert!(rt.find("auth-events").is_none(), "websocket");
    assert!(rt.find("auth-filesystem").is_none(), "stdio");
    assert!(rt.find("auth-error").is_none());
}

#[test]
fn project_config_errors_show_per_file() {
    let mut s = State::with_fixtures();
    s.select_config(3);
    let rt = runtime(s);
    assert!(rt.find("config-error-0").is_some());
    assert!(rt.find("server-web-preview").is_some());
}

#[test]
fn login_shows_waiting_state_and_cancel() {
    let mut s = State::with_fixtures();
    let key = crate::oauth::store::entry_key("figma", "https://mcp.figma.com/mcp");
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    s.auth_jobs.insert(key, crate::state::AuthJob { action: crate::state::AuthAction::Login, cancel: cancel.clone(), url: Some("https://auth/x".into()) });
    let mut rt = runtime(s);
    assert!(rt.find("auth-url-figma").is_some());
    press(&mut rt, "cancel-figma");
    assert!(cancel.load(std::sync::atomic::Ordering::Relaxed));
}

#[test]
fn tabs_switch_views() {
    let mut rt = runtime(State::with_fixtures());
    press(&mut rt, "tab-activity");
    assert_eq!(rt.state.tab, Tab::Activity);
    assert!(rt.find("event-6").is_some());
    press(&mut rt, "tab-tools");
    press(&mut rt, "tool-server-filesystem");
    press(&mut rt, "tool-read_file");
    assert!(rt.find("input-path").is_some());
    press(&mut rt, "run");
    assert_eq!(rt.state.result, Some(Err("path is required".into())));
    press(&mut rt, "tool-server-github");
    assert!(rt.find("tools-error").is_some());
}

#[test]
fn config_picker_groups_targets_and_activates_on_press() {
    let mut rt = runtime(State::with_fixtures());
    for key in ["config-0", "config-1", "config-3", "config-4", "add-path", "browse"] {
        assert!(rt.find(key).is_some(), "no {key}");
    }
    press(&mut rt, "config-1");
    let api = crate::targets::Target::Project(rt.state.paths.home.join("dev/api"));
    assert_eq!(rt.state.active.as_ref().map(|e| &e.target), Some(&api));
}

#[test]
fn settings_tab_lists_scan_folders() {
    let mut rt = runtime(State::with_fixtures());
    press(&mut rt, "tab-settings");
    assert!(rt.find("scan-folder-0").is_some());
    press(&mut rt, "scan-remove-0");
    assert!(rt.state.settings.scan_folders.is_empty());
    assert!(rt.find("scan-folder-0").is_none());
}

#[test]
fn servers_view_shows_each_auth_state() {
    let mut s = State::with_fixtures();
    s.probes.insert(crate::oauth::store::normalize_url("https://mcp.notion.com/mcp"), None);
    let rt = runtime(s);
    assert!(rt.find("auth-state-figma-desktop").is_some() && rt.find("auth-figma-desktop").is_none(), "no login needed: no button");
    assert!(rt.find("auth-state-notion").is_some() && rt.find("auth-notion").is_none(), "checking: no button");
    assert!(rt.find("retry-staging").is_some() && rt.find("auth-staging").is_some(), "unreachable: retry and log in");
    assert!(rt.find("probe-error-staging").is_some());
    assert!(rt.find("auth-linear").is_some() && rt.find("retry-linear").is_none());

    let mut s = State::with_fixtures();
    s.probes.insert(crate::oauth::store::normalize_url("https://mcp.staging.example/mcp"), Some(crate::probe::Probe::Login { metadata: None }));
    let rt = runtime(s);
    assert!(rt.find("auth-notion").is_some(), "OAuth: log in");
    assert!(rt.find("auth-staging").is_some() && rt.find("retry-staging").is_none());
}

fn tool_state() -> State {
    let mut s = State::with_fixtures();
    s.show_tab(Tab::Tools);
    s.refresh_tools("filesystem".into());
    s.select_tool(0);
    s
}

#[test]
fn tool_runs_show_cancel_and_stopped_results() {
    use crate::cli::Fail;
    let mut s = tool_state();
    let flag = s.limit().cancel;
    s.running = true;
    let mut rt = runtime(s);
    press(&mut rt, "cancel-run");
    assert!(flag.load(std::sync::atomic::Ordering::Relaxed));
    assert!(rt.state.cancelling());

    for fail in [Fail::TimedOut(120), Fail::Cancelled] {
        let mut s = tool_state();
        s.result = Some(Err(fail));
        let rt = runtime(s);
        assert!(rt.find("result-error").is_some() && rt.find("cancel-run").is_none());
    }

    let mut s = tool_state();
    s.tools = None;
    let _ = s.limit();
    let rt = runtime(s);
    assert!(rt.find("cancel-list").is_some(), "listing can be cancelled");
}

#[test]
fn tool_docs_render_as_markdown_and_json_results_show() {
    let mut s = State::with_fixtures();
    s.show_tab(Tab::Tools);
    s.refresh_tools("linear".to_owned());
    s.select_tool(0);
    s.form.as_mut().expect("form").fields[0].edit = rune::TextEdit::new("ENG");
    s.execute();
    let rt = runtime(s);
    for key in ["tool-doc", "field-doc-team", "result", "schema"] {
        assert!(rt.find(key).is_some(), "no {key}");
    }
    assert!(rt.state.result.as_ref().is_some_and(|r| r.as_ref().is_ok_and(|t| t.starts_with("{\n"))));
}
