//! mcpu dashboard: a desktop client for the mcpu daemon's REST API.
//!
//! `cargo run` opens the window. Headless: `cargo run -- --scene tools --snap out.png`
//! renders a fixture scene (`--list-scenes` lists them, `--theme dark` switches theme).

mod activity;
mod api;
mod discovery;
mod fixtures;
mod form;
mod format;
mod scan;
mod settings;
mod state;
mod targets;
mod views;

use std::sync::Arc;
use std::time::Duration;

use rune::{App, AppSpec, Tx, WakeKey, Waker};

use crate::api::HttpApi;
use crate::settings::Settings;
use crate::state::{State, Tab};
use crate::targets::Paths;

const ACTIVITY_WAKE: WakeKey = WakeKey::new(1);

fn setup(s: &mut State, waker: Waker) {
    s.waker = Some(waker);
}

/// Applies finished requests, and polls `/api/activity` about once a second.
fn poll(s: &mut State, t: f64, tx: &mut Tx) -> bool {
    let mut changed = s.drain();
    if s.port.is_some() {
        if t >= s.next_activity_at {
            s.next_activity_at = t + 1.0;
            s.poll_activity();
            changed |= s.sync;
        }
        tx.wake_after_key(ACTIVITY_WAKE, Duration::from_secs(1));
    }
    changed
}

fn fixtures(s: &mut State, tab: Tab) {
    *s = State::with_fixtures(false);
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
    ("daemons", |s| fixtures(s, Tab::Daemons)),
    ("tools", |s| {
        tool_scene(s, "filesystem", 0);
        if let Some(form) = &mut s.form {
            form.fields[0].edit = rune::TextEdit::new("/tmp/notes.txt");
        }
        s.execute();
    }),
    ("tools-json", |s| tool_scene(s, "filesystem", 1)),
    ("tools-not-connected", |s| {
        fixtures(s, Tab::Tools);
        s.refresh_tools("github".to_owned());
    }),
    ("activity", |s| fixtures(s, Tab::Activity)),
    ("activity-errors", |s| {
        fixtures(s, Tab::Activity);
        s.filter_kind = Some("error".to_owned());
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
    ("legacy", |s| {
        *s = State::with_fixtures(true);
        s.show_tab(Tab::Servers);
    }),
    ("legacy-activity", |s| {
        *s = State::with_fixtures(true);
        s.show_tab(Tab::Activity);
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
    let mut s = State::new(Arc::new(HttpApi::new()), paths, settings, path);
    s.notice = notice;
    s
}

fn main() {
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
        // Daemon discovery, the folder scan and the first requests start after the first frame.
        .on_ready(move |_| {
            handle.update(|s, _| {
                s.refresh_daemons();
                s.rescan();
            })
        })
        .run();
}
