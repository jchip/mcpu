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
fn servers_view_shows_login_controls_for_http_servers() {
    let rt = runtime(State::with_fixtures(false));
    assert!(rt.find("server-github").is_some());
    assert!(rt.find("auth-internal-api").is_some());
    assert!(rt.find("auth-filesystem").is_none(), "stdio servers have no login");
    assert!(rt.find("auth-error").is_none());
}

#[test]
fn legacy_daemon_shows_auth_not_available() {
    let rt = runtime(State::with_fixtures(true));
    assert!(rt.find("auth-error").is_some());
    assert!(rt.find("auth-internal-api").is_none());
}

#[test]
fn tabs_switch_views() {
    let mut rt = runtime(State::with_fixtures(false));
    press(&mut rt, "tab-daemons");
    assert_eq!(rt.state.tab, Tab::Daemons);
    assert!(rt.find("conn-1").is_some());
    press(&mut rt, "tab-activity");
    assert!(rt.find("event-6").is_some());
    press(&mut rt, "tab-tools");
    press(&mut rt, "tool-server-filesystem");
    press(&mut rt, "tool-read_file");
    assert!(rt.find("input-path").is_some());
    press(&mut rt, "run");
    assert_eq!(rt.state.result, Some(Err("path is required".into())));
}

#[test]
fn disconnect_button_refreshes_connections() {
    let mut rt = runtime(State::with_fixtures(false));
    press(&mut rt, "tab-daemons");
    press(&mut rt, "disconnect-1");
    assert!(rt.state.notice.is_none());
}

#[test]
fn config_picker_groups_targets_and_activates_on_press() {
    let mut rt = runtime(State::with_fixtures(false));
    for key in ["config-0", "config-1", "config-3", "config-4", "add-path", "browse"] {
        assert!(rt.find(key).is_some(), "no {key}");
    }
    press(&mut rt, "config-1");
    let api = crate::targets::Target::Project(rt.state.paths.home.join("dev/api"));
    assert_eq!(rt.state.active.as_ref().map(|e| &e.target), Some(&api));
}

#[test]
fn settings_tab_lists_scan_folders() {
    let mut rt = runtime(State::with_fixtures(false));
    press(&mut rt, "tab-settings");
    assert!(rt.find("scan-folder-0").is_some());
    press(&mut rt, "scan-remove-0");
    assert!(rt.state.settings.scan_folders.is_empty());
    assert!(rt.find("scan-folder-0").is_none());
}
