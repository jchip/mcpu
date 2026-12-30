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
    s.auth_jobs.insert(key, crate::state::AuthJob { action: crate::state::AuthAction::Login, cancel: cancel.clone(), url: Some("https://auth/x".into()), auto: None });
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

// --- Tool form against Atlassian's editJiraIssue schema ---

use std::sync::{Arc, Mutex};

use serde_json::{Value, json};

use crate::cli::{Fail, Limit, Output, Runner};
use crate::fixtures::{FakeCli, JIRA_PARAMS};

/// Each `mcpu` argv the CLI was given.
type Runs = Arc<Mutex<Vec<Vec<String>>>>;

/// The fixture CLI, keeping each argv.
struct Recorder(Runs);

impl Runner for Recorder {
    fn run(&self, program: &std::path::Path, args: &[String], cwd: &std::path::Path, limit: &Limit, login_env: bool) -> Result<Output, Fail> {
        self.0.lock().unwrap().push(args.to_vec());
        FakeCli.run(program, args, cwd, limit, login_env)
    }
}

/// The fixture CLI, keeping each run's `login_env`.
struct EnvRecorder(Arc<Mutex<Vec<bool>>>);

impl Runner for EnvRecorder {
    fn run(&self, program: &std::path::Path, args: &[String], cwd: &std::path::Path, limit: &Limit, login_env: bool) -> Result<Output, Fail> {
        self.0.lock().unwrap().push(login_env);
        FakeCli.run(program, args, cwd, limit, login_env)
    }
}

/// The Tools tab on a tool, with every argv the CLI gets.
fn recorded_tool(server: &str, tool: usize) -> (Runtime<State>, Runs) {
    let runs = Arc::default();
    let mut s = State::with_runner(Box::new(Recorder(Arc::clone(&runs))));
    s.show_tab(Tab::Tools);
    s.refresh_tools(server.to_owned());
    s.select_tool(tool);
    (runtime(s), runs)
}

/// The last `call` argv.
fn last_call(runs: &Runs) -> Vec<String> {
    runs.lock().unwrap().iter().rev().find(|a| a.iter().any(|x| x == "call")).cloned().expect("no call")
}

/// Parses tool arguments the way `mcpu call` does: `--<key>:<type>=<value>`, split at the
/// first `=`, and `JSON.parse` for the `object` type.
fn cli_params(args: &[String]) -> Value {
    let start = args.iter().position(|a| a == "call").expect("call") + 3;
    let mut out = serde_json::Map::new();
    for arg in &args[start..] {
        let (head, raw) = arg.strip_prefix("--").and_then(|a| a.split_once('=')).unwrap_or_else(|| panic!("bad arg {arg}"));
        let (key, ty) = head.split_once(':').unwrap_or_else(|| panic!("untyped arg {arg}"));
        assert_eq!(ty, "object", "{arg}");
        out.insert(key.to_owned(), serde_json::from_str(raw).unwrap_or_else(|e| panic!("{arg}: {e}")));
    }
    Value::Object(out)
}

fn jira_params() -> Value {
    serde_json::from_str(JIRA_PARAMS).unwrap()
}

/// The exact argv for [`JIRA_PARAMS`].
const JIRA_ARGV: [&str; 8] = [
    "--json",
    "call",
    "atlassian",
    "editJiraIssue",
    r#"--cloudId:object="acme""#,
    r#"--issueIdOrKey:object="EXP-123""#,
    r###"--fields:object=[{"id":"labels","value":["a","b"]},{"id":"customfield_10004","value":1},{"name":"Description","value":"## Summary\n\n- one\n- two\n\n```sh\necho hi\n```"},{"name":"Summary","value":"Say \"hi\" to $USER: a=b, c,d \\ 🚀"}]"###,
    r#"--contentFormat:object="markdown""#,
];

#[test]
fn jira_schema_falls_back_to_one_json_box() {
    let (rt, _) = recorded_tool("atlassian", 0);
    let form = rt.state.form.as_ref().expect("form");
    assert!(!form.supported && form.raw, "nested assignee and fields");
    assert_eq!(form.json.text, "{}");
    assert!(rt.find("params-json").is_some());
    assert!(rt.find("toggle-json").is_none(), "no form to switch to");
    assert!(rt.find("input-cloudId").is_none());
    assert!(rt.find("schema").is_some(), "the schema shows what to type");
}

#[test]
fn jira_json_reaches_the_cli_unchanged() {
    let (mut rt, runs) = recorded_tool("atlassian", 0);
    rt.state.form.as_mut().unwrap().json = rune::TextEdit::new(JIRA_PARAMS);
    press(&mut rt, "run");
    assert_eq!(rt.state.result, Some(Ok(crate::fixtures::CALL_OUTPUT.to_owned())));
    let args = last_call(&runs);
    assert_eq!(args, JIRA_ARGV);
    // Strings stay strings, numbers numbers, newlines and escapes intact.
    let back = cli_params(&args);
    assert_eq!(back, jira_params());
    assert_eq!(back["fields"][1]["value"], json!(1));
    assert_eq!(back["fields"][3]["value"], "Say \"hi\" to $USER: a=b, c,d \\ 🚀");
    assert!(back["fields"][2]["value"].as_str().unwrap().contains("\n- two\n"));
}

/// editJiraIssue without its nested parameters, plus string, boolean and number
/// parameters with defaults, so every parameter gets a field.
fn flat_jira_tool() -> crate::cli::Tool {
    let tool: crate::cli::Tool = serde_json::from_str(include_str!("../../tests/fixtures/atl-editJiraIssue.json")).unwrap();
    let mut schema = tool.input_schema.clone();
    let props = schema["properties"].as_object_mut().unwrap();
    props.retain(|_, p| !matches!(p["type"].as_str(), Some("object" | "array")));
    props.insert("summary".into(), json!({ "type": "string", "description": "One line" }));
    props.insert("description".into(), json!({ "type": "string", "description": "Markdown body" }));
    props.insert("notifyUsers".into(), json!({ "type": "boolean", "default": true }));
    props.insert("storyPoints".into(), json!({ "type": "number", "default": 0.5 }));
    crate::cli::Tool { input_schema: schema, ..tool }
}

/// A window tall enough to show every field and the Run button.
fn flat_form() -> (Runtime<State>, Runs) {
    let (rt, runs) = recorded_tool("atlassian", 0);
    let mut s = rt.state;
    s.tools = Some(Ok(vec![flat_jira_tool()]));
    s.select_tool(0);
    let mut rt = Runtime::new(s, super::view, (1180.0, 2400.0), Env { system_dark: false, scale: 1.0 });
    rt.frame(0.0);
    (rt, runs)
}

/// Presses the first choice of an enum field.
fn press_first_choice(rt: &mut Runtime<State>, name: &str) {
    let ([x, y, _, h], _) = rt.presented(&format!("input-{name}")).unwrap_or_else(|| panic!("no enum {name}"));
    rt.pointer_down(x + 8.0, y + h / 2.0);
    rt.pointer_up(x + 8.0, y + h / 2.0);
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
}

fn set(rt: &mut Runtime<State>, name: &str, text: &str) {
    let form = rt.state.form.as_mut().unwrap();
    form.fields.iter_mut().find(|f| f.name == name).unwrap_or_else(|| panic!("no field {name}")).edit = rune::TextEdit::new(text);
    rt.frame(1.0 / 60.0);
}

const MARKDOWN: &str = "## Steps\n\n1. Open `a=b`\n2. Run:\n\n```sh\necho \"$HOME\"\n```\n";
const TRICKY: &str = r#"Say "hi" to $USER: a=b, c,d \ C:\tmp 🚀 --x=1"#;

/// What a filled flat form sends, in field order: required first, then schema order.
fn flat_argv() -> Vec<String> {
    let s = |v: Value| v.to_string();
    let mut argv: Vec<String> = ["--json", "call", "atlassian", "editJiraIssue"].map(String::from).to_vec();
    argv.extend([
        format!("--cloudId:object={}", s(json!("acme"))),
        r#"--issueIdOrKey:object="10042""#.to_owned(),
        r#"--contentFormat:object="markdown""#.to_owned(),
        "--rankCustomFieldId:object=10019".to_owned(),
        format!("--summary:object={}", s(json!(TRICKY))),
        format!("--description:object={}", s(json!(MARKDOWN))),
        "--notifyUsers:object=true".to_owned(),
        "--storyPoints:object=0.5".to_owned(),
    ]);
    argv
}

fn fill_flat(rt: &mut Runtime<State>) {
    set(rt, "cloudId", "acme");
    set(rt, "issueIdOrKey", "10042");
    set(rt, "rankCustomFieldId", "10019");
    set(rt, "summary", TRICKY);
    set(rt, "description", MARKDOWN);
    press_first_choice(rt, "contentFormat");
}

#[test]
fn flat_jira_fields_render_with_required_marks_enums_and_defaults() {
    let (rt, _) = flat_form();
    let form = rt.state.form.as_ref().unwrap();
    assert!(form.supported && !form.raw);
    let names: Vec<&str> = form.fields.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names[..2], ["cloudId", "issueIdOrKey"], "required first");
    for f in &form.fields {
        assert!(rt.find(&format!("input-{}", f.name)).is_some(), "no input for {}", f.name);
        assert_eq!(f.required, names[..2].contains(&f.name.as_str()), "{}", f.name);
    }
    let field = |n: &str| form.fields.iter().find(|f| f.name == n).unwrap();
    assert_eq!(field("contentFormat").kind, crate::form::FieldKind::Enum(vec![json!("markdown"), json!("html")]));
    assert_eq!(field("contentFormat").choice, None, "no default: unset");
    assert_eq!(field("rankCustomFieldId").kind, crate::form::FieldKind::Integer);
    assert_eq!(field("notifyUsers").on, Some(true));
    assert_eq!(field("storyPoints").edit.text, "0.5");
    assert!(rt.find("field-doc-cloudId").is_some());
}

#[test]
fn flat_jira_form_sends_exact_argv_and_values_round_trip() {
    let (mut rt, runs) = flat_form();
    fill_flat(&mut rt);
    press(&mut rt, "run");
    assert!(rt.state.result.as_ref().is_some_and(|r| r.is_ok()), "{:?}", rt.state.result);
    let args = last_call(&runs);
    assert_eq!(args, flat_argv());
    let back = cli_params(&args);
    assert_eq!(back["issueIdOrKey"], json!("10042"), "a numeric-looking string stays a string");
    assert_eq!(back["rankCustomFieldId"], json!(10019));
    assert_eq!(back["summary"], json!(TRICKY));
    assert_eq!(back["description"], json!(MARKDOWN));
    assert_eq!(back["storyPoints"], json!(0.5));
}

#[test]
fn flat_jira_edit_as_json_sends_the_same_argv() {
    let (mut rt, runs) = flat_form();
    fill_flat(&mut rt);
    press(&mut rt, "toggle-json");
    assert!(rt.state.form.as_ref().unwrap().raw);
    assert!(rt.find("params-json").is_some());
    press(&mut rt, "run");
    assert_eq!(last_call(&runs), flat_argv());
}

#[test]
fn flat_jira_empty_optionals_are_omitted() {
    let (mut rt, runs) = flat_form();
    set(&mut rt, "cloudId", "acme");
    set(&mut rt, "issueIdOrKey", "EXP-1");
    set(&mut rt, "summary", "   ");
    set(&mut rt, "storyPoints", "");
    press(&mut rt, "run");
    let args = last_call(&runs);
    assert_eq!(
        args,
        ["--json", "call", "atlassian", "editJiraIssue", r#"--cloudId:object="acme""#, r#"--issueIdOrKey:object="EXP-1""#, "--notifyUsers:object=true"]
    );
    // Picking an enum twice unsets it again.
    press_first_choice(&mut rt, "contentFormat");
    press_first_choice(&mut rt, "contentFormat");
    press(&mut rt, "run");
    assert_eq!(last_call(&runs).len(), 7);
}

#[test]
fn jira_json_without_required_parameters_does_not_run() {
    let (mut rt, runs) = recorded_tool("atlassian", 0);
    rt.state.form.as_mut().unwrap().json = rune::TextEdit::new(r#"{ "cloudId": "acme", "fields": [] }"#);
    press(&mut rt, "run");
    assert_eq!(rt.state.result, Some(Err("issueIdOrKey is required".into())));
    assert!(rt.find("result-error").is_some());
    assert!(runs.lock().unwrap().iter().all(|a| !a.iter().any(|x| x == "call")), "no call");
}

#[test]
fn flat_jira_json_edits_go_back_to_the_form_or_say_why_not() {
    let (mut rt, runs) = flat_form();
    press(&mut rt, "toggle-json");
    let edited = r#"{ "cloudId": "acme", "issueIdOrKey": "EXP-2", "summary": "line 1\nline 2" }"#;
    rt.state.form.as_mut().unwrap().json = rune::TextEdit::new(edited);
    press(&mut rt, "toggle-json");
    assert!(!rt.state.form.as_ref().unwrap().raw);
    press(&mut rt, "run");
    assert_eq!(
        last_call(&runs),
        ["--json", "call", "atlassian", "editJiraIssue", r#"--cloudId:object="acme""#, r#"--issueIdOrKey:object="EXP-2""#, r#"--summary:object="line 1\nline 2""#]
    );

    press(&mut rt, "toggle-json");
    rt.state.form.as_mut().unwrap().json = rune::TextEdit::new(r#"{ "summary": ["a"] }"#);
    press(&mut rt, "toggle-json");
    assert!(rt.state.form.as_ref().unwrap().raw, "nested value: stays JSON");
    assert!(rt.find("json-note").is_some());
}

#[test]
fn logins_under_urls_not_in_config_show_as_stale_with_log_out() {
    let mut rt = Runtime::new(State::with_fixtures(), super::view, (1180.0, 2400.0), Env { system_dark: false, scale: 1.0 });
    rt.frame(0.0);
    assert!(rt.find("stale-notion").is_some(), "logged in under an old URL");
    assert!(rt.find("stale-linear").is_none() && rt.find("stale-figma").is_none());
    assert!(rt.find("auth-notion").is_some(), "the configured URL still offers Log in");
    press(&mut rt, "logout-stale-notion");
    assert_eq!(rt.state.notice.as_deref(), Some("notion logout: fixture logout failed"), "logout ran for the server");
}

#[test]
fn extra_accounts_get_their_own_rows_and_controls() {
    let key = |account| crate::oauth::store::account_key("atlassian", "https://mcp.atlassian.com/v1/mcp", Some(account));
    let mut s = State::with_accounts();
    let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
    s.auth_jobs.insert(key("bot"), crate::state::AuthJob { action: crate::state::AuthAction::Login, cancel: cancel.clone(), url: Some("https://auth/x".into()), auto: None });
    let mut rt = runtime(s);
    for present in [
        "account-atlassian",
        "auth-atlassian",
        "auto-refresh-atlassian",
        "login-atlassian ro",
        "profiles-atlassian ro",
        "refresh-atlassian ro",
        "auto-refresh-atlassian ro",
        "auth-url-atlassian bot",
        "stale-atlassian ro",
        "stale-atlassian old",
    ] {
        assert!(rt.find(present).is_some(), "no {present}");
    }
    assert!(rt.find("refresh-atlassian").is_none(), "work is not expired");
    assert!(rt.find("stale-atlassian").is_none());
    assert!(rt.find("account-notion").is_none(), "no accounts: no name");

    press(&mut rt, "cancel-atlassian bot");
    assert!(cancel.load(std::sync::atomic::Ordering::Relaxed));
    press(&mut rt, "auto-refresh-atlassian ro");
    assert!(!rt.state.settings.auto_refresh_for(&key("ro")) && rt.state.settings.auto_refresh_for(&key("work")));
    // Fixture logouts fail and name the login they ran for.
    for (button, who) in [("auth-atlassian", "atlassian (work)"), ("auth-atlassian ro", "atlassian (ro)"), ("logout-stale-atlassian old", "atlassian (old)")] {
        press(&mut rt, button);
        assert_eq!(rt.state.notice.take(), Some(format!("{who} logout: fixture logout failed")));
        rt.frame(0.1);
    }
}

#[test]
fn auto_refresh_switches_per_login_and_in_settings() {
    let linear = crate::oauth::store::entry_key("linear", "https://mcp.linear.app/mcp");
    let mut s = State::with_fixtures();
    s.refresh_retry.insert(linear.clone(), (0, "invalid_grant".into()));
    let mut rt = Runtime::new(s, super::view, (1180.0, 2400.0), Env { system_dark: false, scale: 1.0 });
    rt.frame(0.0);
    assert!(rt.find("auto-refresh-linear").is_some() && rt.find("auto-refresh-figma").is_some(), "logged in");
    assert!(rt.find("auto-refresh-notion").is_none(), "not logged in under the configured URL");
    assert!(rt.find("auto-refresh-error-linear").is_some());
    press(&mut rt, "auto-refresh-linear");
    assert!(!rt.state.settings.auto_refresh_for(&linear));
    assert!(rt.state.settings.auto_refresh(), "the default stays on");
    press(&mut rt, "tab-settings");
    press(&mut rt, "auto-refresh-default");
    assert!(!rt.state.settings.auto_refresh());
}

#[test]
fn login_shell_env_switch_reaches_each_mcpu_run() {
    let flags: Arc<Mutex<Vec<bool>>> = Arc::default();
    let mut s = State::with_runner(Box::new(EnvRecorder(Arc::clone(&flags))));
    s.refresh_tools("atlassian".into());
    let mut rt = Runtime::new(s, super::view, (1180.0, 2400.0), Env { system_dark: false, scale: 1.0 });
    rt.frame(0.0);
    assert!(rt.state.settings.login_shell_env(), "on by default");
    press(&mut rt, "tab-settings");
    press(&mut rt, "login-shell-env");
    assert!(!rt.state.settings.login_shell_env());
    rt.state.refresh_tools("atlassian".into());
    assert_eq!(*flags.lock().unwrap(), [true, false]);
}

/// Focuses a field by pressing it, then types `text`; `\n` is the Return key.
fn type_into(rt: &mut Runtime<State>, key: &str, text: &str) {
    use rune::{Key, KeyEvent, Mods};
    press(rt, key);
    for line in text.split_inclusive('\n') {
        let (body, enter) = line.strip_suffix('\n').map_or((line, false), |b| (b, true));
        if !body.is_empty() {
            rt.key(KeyEvent { key: Key::Text(body.into()), mods: Mods::default() });
        }
        if enter {
            rt.key(KeyEvent { key: Key::Enter, mods: Mods::default() });
        }
        rt.frame(1.0 / 60.0);
    }
}

#[test]
fn string_fields_take_multi_line_text_and_send_it_as_one_json_string() {
    let (mut rt, runs) = flat_form();
    set(&mut rt, "cloudId", "acme");
    set(&mut rt, "issueIdOrKey", "EXP-3");
    type_into(&mut rt, "input-description", "## Notes\n\n- one\n");
    let field = rt.state.form.as_ref().unwrap().fields.iter().find(|f| f.name == "description").unwrap();
    assert_eq!(field.edit.text, "## Notes\n\n- one\n", "Return adds a line");
    press(&mut rt, "run");
    let args = last_call(&runs);
    assert!(args.iter().any(|a| a == r###"--description:object="## Notes\n\n- one\n""###), "{args:?}");
    assert_eq!(cli_params(&args)["description"], json!("## Notes\n\n- one\n"));
}

#[test]
fn doc_links_open_in_the_browser_only_for_http() {
    let opened: Arc<Mutex<Vec<String>>> = Arc::default();
    let mut s = State::with_fixtures();
    let log = opened.clone();
    s.services = Arc::new(crate::state::Services {
        runner: Box::new(crate::fixtures::FakeCli),
        auth: Box::new(crate::fixtures::FakeAuth),
        prober: Box::new(crate::fixtures::FakeProber),
        open: Box::new(move |url| {
            log.lock().unwrap().push(url.to_owned());
            Ok(())
        }),
    });
    s.show_tab(Tab::Tools);
    s.refresh_tools("linear".into());
    s.select_tool(0);
    let mut rt = runtime(s);
    assert!(rt.find("file:///etc/hosts").is_none(), "not a link");
    press(&mut rt, "https://linear.app/docs/mcp");
    assert_eq!(*opened.lock().unwrap(), ["https://linear.app/docs/mcp"]);
    rt.state.open_link("file:///etc/hosts");
    rt.state.open_link("javascript:alert(1)");
    assert_eq!(opened.lock().unwrap().len(), 1, "only http(s)");
}

#[test]
fn long_tool_docs_collapse_with_a_toggle() {
    let mut s = State::with_fixtures();
    s.show_tab(Tab::Tools);
    s.refresh_tools("internal-api".into());
    s.select_tool(0);
    let mut rt = Runtime::new(s, super::view, (1180.0, 3000.0), Env { system_dark: false, scale: 1.0 });
    rt.frame(0.0);
    assert!(rt.find("doc-toggle").is_some(), "long doc: Show more");
    let collapsed = rt.presented("tool-doc").expect("doc").0[3];
    press(&mut rt, "doc-toggle");
    assert!(rt.state.doc_open);
    assert!(rt.presented("tool-doc").expect("doc").0[3] > collapsed, "shows the whole doc");
    press(&mut rt, "doc-toggle");
    assert!(!rt.state.doc_open);
    press(&mut rt, "tool-search");
    press(&mut rt, "tool-server-linear");
    press(&mut rt, "tool-list_issues");
    assert!(rt.find("doc-toggle").is_none(), "short doc: no toggle");
}

fn key(rt: &mut Runtime<State>, key: rune::Key) {
    rt.key(rune::KeyEvent { key, mods: rune::Mods::default() });
    rt.frame(1.0 / 60.0);
}

#[test]
fn activity_search_combines_with_chips_and_clears() {
    let mut rt = runtime(State::with_fixtures());
    press(&mut rt, "tab-activity");
    type_into(&mut rt, "activity-search", "ENOENT");
    assert!(rt.find("event-5").is_some() && rt.find("event-6").is_none(), "message match only");
    key(&mut rt, rune::Key::Escape);
    assert_eq!(rt.state.activity_search.text, "");
    assert!(rt.find("event-6").is_some());

    type_into(&mut rt, "activity-search", "read_file");
    assert!(rt.find("event-5").is_some() && rt.find("event-6").is_some());

    let mut s = State::with_fixtures();
    s.show_tab(Tab::Activity);
    s.activity_search = rune::TextEdit::new("read_file");
    s.filter_kind = Some("call".to_owned());
    let mut rt = runtime(s);
    assert!(rt.find("event-5").is_none() && rt.find("event-6").is_some(), "chips narrow the search");
    press(&mut rt, "action");
    assert_eq!(rt.state.activity_search.text, "", "clear button");
    assert!(rt.find("event-3").is_some());

    let mut s = State::with_fixtures();
    s.show_tab(Tab::Activity);
    s.activity_search = rune::TextEdit::new("read_file");
    s.filter_server = Some("linear".to_owned());
    let rt = runtime(s);
    assert!(rt.find("activity-empty").is_some());
}

#[test]
fn search_text_persists_across_tabs() {
    let mut rt = runtime(State::with_fixtures());
    press(&mut rt, "tab-activity");
    type_into(&mut rt, "activity-search", "linear");
    press(&mut rt, "tab-settings");
    press(&mut rt, "tab-activity");
    assert_eq!(rt.state.activity_search.text, "linear");
    assert!(rt.find("event-3").is_some() && rt.find("event-6").is_none());
}

#[test]
fn servers_search_and_status_chips_filter_cards() {
    let mut rt = runtime(State::with_fixtures());
    type_into(&mut rt, "server-search", "linear");
    assert!(rt.find("server-linear").is_some() && rt.find("server-github").is_none());
    key(&mut rt, rune::Key::Escape);
    assert!(rt.find("server-github").is_some());
    press(&mut rt, "server-filter-needs-login");
    assert!(rt.find("server-notion").is_some() && rt.find("server-linear").is_none() && rt.find("server-github").is_none());
    type_into(&mut rt, "server-search", "linear");
    assert!(rt.find("servers-empty").is_some());
    press(&mut rt, "server-filter-all");
    assert!(rt.find("server-linear").is_some());
    press(&mut rt, "tab-tools");
    press(&mut rt, "tab-servers");
    assert_eq!(rt.state.server_search.text, "linear", "kept across tabs");
}

#[test]
fn tool_search_matches_name_or_description_and_survives_server_changes() {
    let tool = |name: &str, desc: Option<&str>| crate::cli::Tool { name: name.into(), description: desc.map(Into::into), ..Default::default() };
    assert!(tool("read_file", None).matches("READ"));
    assert!(tool("read_file", Some("Read the complete contents of a file.")).matches("contents file"));
    assert!(!tool("read_file", None).matches("search"));

    let mut rt = runtime(tool_state());
    type_into(&mut rt, "tool-search", "recursively");
    assert!(rt.find("tool-search_files").is_some() && rt.find("tool-read_file").is_none(), "description match");
    assert!(rt.find("input-path").is_some(), "the selected tool stays open");
    press(&mut rt, "tool-search_files");
    assert_eq!(rt.state.selected_tool().map(|t| t.name.as_str()), Some("search_files"), "filtered rows keep their index");
    press(&mut rt, "tool-server-linear");
    assert!(rt.find("tools-empty").is_some());
    assert_eq!(rt.state.tool_search.text, "recursively", "kept across servers");
    press(&mut rt, "action");
    assert!(rt.find("tool-list_issues").is_some());
}

#[test]
fn config_groups_collapse_and_keep_their_counts() {
    let mut rt = runtime(State::with_fixtures());
    assert!(rt.find("group-count-projects").is_some());
    assert!(rt.find("config-1").is_some() && rt.find("config-3").is_some());
    press(&mut rt, "group-projects");
    assert!(rt.find("config-1").is_none() && rt.find("config-3").is_none(), "projects hidden");
    assert!(rt.find("config-0").is_some() && rt.find("config-4").is_some(), "other groups stay open");
    assert!(rt.find("group-count-projects").is_some(), "the header and its count stay");
    assert!(rt.state.settings.collapsed_groups.contains("projects"));
    press(&mut rt, "group-projects");
    assert!(rt.find("config-1").is_some());
    assert!(rt.state.settings.collapsed_groups.is_empty());
}

#[test]
fn sidebar_collapses_to_a_rail_of_view_tabs() {
    let mut rt = runtime(State::with_fixtures());
    press(&mut rt, "sidebar-toggle");
    assert!(rt.state.settings.sidebar_collapsed);
    assert!(rt.find("configs").is_none() && rt.find("add-path").is_none(), "rail has no config picker");
    press(&mut rt, "tab-activity");
    assert_eq!(rt.state.tab, Tab::Activity, "rail icons switch views");
    press(&mut rt, "sidebar-toggle");
    assert!(!rt.state.settings.sidebar_collapsed);
    assert!(rt.find("configs").is_some() && rt.find("add-path").is_some());
}

#[test]
fn collapse_states_are_saved_in_settings() {
    let root = crate::targets::tests::temp_dir("nav-collapse");
    let file = root.join("dashboard.json");
    let mut s = State::with_fixtures();
    s.settings_path = Some(file.clone());
    let mut rt = runtime(s);
    press(&mut rt, "group-files");
    press(&mut rt, "sidebar-toggle");
    let saved = crate::settings::Settings::load(&file, &rt.state.paths).unwrap();
    assert!(saved.sidebar_collapsed);
    assert_eq!(saved.collapsed_groups.into_iter().collect::<Vec<_>>(), ["files"]);
    std::fs::remove_dir_all(&root).unwrap();
}

// --- Editing servers ---

const HOME_CONFIG: &str = r#"{ "execEnabled": false, "linear": { "url": "https://mcp.linear.app/mcp" }, "fs": { "command": "fs-mcp", "env": { "K": "v" } } }"#;

fn user_config(rt: &Runtime<State>) -> serde_json::Map<String, Value> {
    serde_json::from_str(&std::fs::read_to_string(rt.state.paths.user_config()).unwrap()).unwrap()
}

#[test]
fn add_server_through_the_form_writes_the_user_config() {
    let mut rt = runtime(State::in_home("view-add", HOME_CONFIG));
    press(&mut rt, "server-add");
    assert!(rt.find("editor").is_some() && rt.find("server-linear").is_none(), "the editor replaces the list");
    type_into(&mut rt, "editor-name", "notion");
    type_into(&mut rt, "editor-url", "https://mcp.notion.com/mcp");
    press(&mut rt, "editor-save");
    assert!(rt.find("editor").is_none() && rt.find("server-notion").is_some());
    let keys: Vec<String> = user_config(&rt).keys().cloned().collect();
    assert_eq!(keys, ["execEnabled", "linear", "fs", "notion"]);
}

#[test]
fn edit_switches_between_form_and_json_and_shows_save_errors() {
    let mut rt = runtime(State::in_home("view-edit", HOME_CONFIG));
    press(&mut rt, "edit-fs");
    assert!(rt.find("editor-command").is_some() && rt.find("editor-pair-key-0").is_some(), "stdio fields and env rows");
    press(&mut rt, "editor-json");
    assert!(rt.find("editor-json-text").is_some() && rt.find("editor-command").is_none());
    rt.state.editor.as_mut().unwrap().json = rune::TextEdit::new(r#"{ "args": [] }"#);
    rt.frame(1.0 / 60.0);
    press(&mut rt, "editor-save");
    assert!(rt.find("editor-error").is_some(), "invalid entry: not saved");
    assert_eq!(user_config(&rt)["fs"], json!({ "command": "fs-mcp", "env": { "K": "v" } }));
    rt.state.editor.as_mut().unwrap().json = rune::TextEdit::new(r#"{ "command": "fs2" }"#);
    press(&mut rt, "editor-form");
    assert!(rt.find("editor-command").is_some() && rt.find("editor-pair-key-0").is_none());
    press(&mut rt, "editor-pair-add");
    assert!(rt.find("editor-pair-key-0").is_some());
    press(&mut rt, "editor-pair-remove-0");
    press(&mut rt, "editor-cancel");
    assert!(rt.find("editor").is_none() && rt.find("server-fs").is_some());
    assert_eq!(user_config(&rt)["fs"]["command"], "fs-mcp", "cancel writes nothing");
}

#[test]
fn delete_asks_first_and_says_the_login_stays() {
    let mut rt = runtime(State::in_home("view-delete", HOME_CONFIG));
    press(&mut rt, "delete-linear");
    assert!(rt.find("confirm-delete-linear").is_some());
    assert!(rt.a11y_json().contains("OAuth login is not"));
    press(&mut rt, "delete-cancel");
    assert!(rt.find("confirm-delete-linear").is_none() && rt.find("server-linear").is_some());
    press(&mut rt, "delete-linear");
    press(&mut rt, "delete-confirm");
    assert!(rt.find("server-linear").is_none());
    assert!(!user_config(&rt).contains_key("linear") && user_config(&rt).contains_key("execEnabled"));
}

#[test]
fn edit_form_masks_env_values_until_secrets_show() {
    let mut s = State::with_fixtures();
    s.open_edit("github");
    let mut rt = runtime(s);
    assert!(rt.find("editor-pair-value-0").is_some());
    assert!(!rt.a11y_json().contains("ghp_secretsecret"), "masked");
    press(&mut rt, "editor-reveal");
    assert!(rt.state.reveal && rt.a11y_json().contains("ghp_secretsecret"), "shown");
    press(&mut rt, "editor-pair-add");
    press(&mut rt, "editor-reveal");
    assert!(rt.state.editor.as_ref().unwrap().env.iter().all(|p| p.value.is_secure()), "masked again, new rows too");
}

// --- Selectable text and Copy ---

/// Triple-clicks the text under `key`, which selects its paragraph.
fn triple_click(rt: &mut Runtime<State>, key: &str) -> Option<String> {
    let ([x, y, _, h], _) = rt.presented(key).unwrap_or_else(|| panic!("no {key}"));
    let (x, y) = (x + 4.0, y + h / 2.0);
    for _ in 0..3 {
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.05);
    }
    rt.selected_text()
}

#[test]
fn urls_errors_events_and_docs_can_be_selected() {
    let mut s = State::with_fixtures();
    s.notice = Some("figma login: invalid_grant".into());
    let mut rt = runtime(s);
    assert_eq!(triple_click(&mut rt, "target-atlassian").as_deref(), Some("https://mcp.atlassian.com/v1/mcp"));
    assert_eq!(triple_click(&mut rt, "notice/body/description").as_deref(), Some("figma login: invalid_grant"));

    press(&mut rt, "tab-activity");
    assert_eq!(triple_click(&mut rt, "event-message-5").as_deref(), Some("ENOENT: no such file"));

    let mut s = State::with_fixtures();
    s.show_tab(Tab::Tools);
    s.refresh_tools("linear".into());
    s.select_tool(0);
    let mut rt = runtime(s);
    assert!(triple_click(&mut rt, "tool-doc").is_some_and(|t| !t.is_empty()), "Markdown docs");
}

#[test]
fn copy_buttons_put_the_value_on_the_clipboard() {
    let clip = rune::clipboard::memory();
    let mut s = State::with_fixtures();
    s.notice = Some("figma login: invalid_grant".into());
    let mut rt = runtime(s);
    rt.use_clipboard(&clip);
    press(&mut rt, "copy-target-filesystem");
    assert_eq!(clip.text().as_deref().map(|t| t.as_str()), Some("npx -y @modelcontextprotocol/server-filesystem /tmp"));
    press(&mut rt, "notice/trailing/copy");
    assert_eq!(clip.text().as_deref().map(|t| t.as_str()), Some("figma login: invalid_grant"));

    let mut s = tool_state();
    s.form.as_mut().unwrap().fields[0].edit = rune::TextEdit::new("/tmp/notes.txt");
    s.execute();
    let mut rt = runtime(s);
    rt.use_clipboard(&clip);
    press(&mut rt, "copy-result");
    assert_eq!(clip.text().as_deref().map(|t| t.as_str()), Some(crate::fixtures::CALL_OUTPUT));
}

/// The accessible label of the element at `path`, a key or the end of a path.
fn label_of(rt: &Runtime<State>, path: &str) -> Option<String> {
    let tail = format!("/{path}");
    rt.elements().into_iter().find(|e| e.path.ends_with(&tail) || e.key.as_deref() == Some(path)).and_then(|e| e.accessible_name.or(e.label))
}

#[test]
fn a_pressed_copy_button_says_copied_until_the_feedback_ends() {
    let mut s = State::with_fixtures();
    s.notice = Some("figma login: invalid_grant".into());
    let mut rt = runtime(s);
    rt.poll = Some(crate::poll);
    rt.use_clipboard(&rune::clipboard::memory());
    let before = rt.presented("copy-target-filesystem").map(|(r, _)| r[2]);
    press(&mut rt, "copy-target-filesystem");
    assert_eq!(label_of(&rt, "copy-target-filesystem").as_deref(), Some("Copied"));
    for other in ["copy-target-github", "notice/trailing/copy"] {
        assert_eq!(label_of(&rt, other).as_deref(), Some("Copy"), "{other}");
    }
    let after = rt.presented("copy-target-filesystem").map(|(r, _)| r[2]);
    assert_eq!(before, after, "keeps its width");

    rt.frame(1.0);
    assert_eq!(label_of(&rt, "copy-target-filesystem").as_deref(), Some("Copied"), "still within the feedback");
    rt.frame(1.0);
    rt.frame(1.0 / 60.0);
    assert_eq!(label_of(&rt, "copy-target-filesystem").as_deref(), Some("Copy"));

    press(&mut rt, "notice/trailing/copy");
    assert_eq!(label_of(&rt, "notice/trailing/copy").as_deref(), Some("Copied"));
    assert_eq!(label_of(&rt, "copy-target-filesystem").as_deref(), Some("Copy"));
}

#[test]
fn a_long_login_url_wraps_and_leaves_its_copy_button_clear() {
    let mut s = State::with_fixtures();
    let key = crate::oauth::store::entry_key("figma", "https://mcp.figma.com/mcp");
    let url = format!("https://www.figma.com/oauth?client_id=figma-app&state={}&code_challenge={}", "x".repeat(160), "y".repeat(120));
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    s.auth_jobs.insert(key, crate::state::AuthJob { action: crate::state::AuthAction::Login, cancel, url: Some(url.clone()), auto: None });
    let mut rt = Runtime::new(s, super::view, (900.0, 760.0), Env { system_dark: false, scale: 1.0 });
    rt.frame(0.0);
    let clip = rune::clipboard::memory();
    rt.use_clipboard(&clip);

    let warned: Vec<_> = rt.overflow_warnings().into_iter().filter(|w| w.path.contains("auth-url-figma")).map(|w| w.message).collect();
    assert!(warned.is_empty(), "{warned:?}");
    let ([tx, ty, tw, th], _) = rt.presented("auth-url-figma").expect("url");
    let ([bx, by, bw, bh], _) = rt.presented("copy-auth-url-figma").expect("copy");
    let overlap = tx < bx + bw && bx < tx + tw && ty < by + bh && by < ty + th;
    assert!(!overlap, "url {:?} overlaps copy {:?}", [tx, ty, tw, th], [bx, by, bw, bh]);
    assert!(bx + bw <= 900.0, "copy button inside the window");
    press(&mut rt, "copy-auth-url-figma");
    assert_eq!(clip.text().as_deref().map(|t| t.as_str()), Some(url.as_str()));
}
