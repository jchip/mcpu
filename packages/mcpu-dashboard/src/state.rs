//! App state, the messages background requests send back, and how they apply.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use rune::{TextEdit, Waker};
use serde_json::Value;

use crate::activity::ActivityLog;
use crate::api::*;
use crate::discovery::DaemonFile;
use crate::fixtures::FakeApi;
use crate::form::Form;
use crate::scan::{self, ScanResult};
use crate::settings::Settings;
use crate::targets::{ConfigEntry, Paths, Target, collect};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Servers,
    Daemons,
    Tools,
    Activity,
    Settings,
}

pub const TABS: [(Tab, &str); 5] = [
    (Tab::Servers, "Servers & auth"),
    (Tab::Daemons, "Daemons & connections"),
    (Tab::Tools, "Tool browser"),
    (Tab::Activity, "Logs & activity"),
    (Tab::Settings, "Settings"),
];

/// A background request's answer, tagged with the daemon port it was for.
pub enum Msg {
    Daemons(Vec<DaemonFile>),
    Status(u16, ApiResult<DaemonStatus>),
    Servers(u16, ApiResult<Vec<ServerInfo>>),
    Auth(u16, ApiResult<Vec<AuthStatus>>),
    AuthDone(u16, String, ApiResult<()>),
    Connections(u16, ApiResult<Vec<Connection>>),
    Connected(u16, String, ApiResult<()>),
    Disconnected(u16, ApiResult<()>),
    Tools(u16, String, ApiResult<Vec<Tool>>),
    Executed(u16, ApiResult<Value>),
    Activity(u16, ApiResult<ActivityPage>),
    /// A scan result and the scan's number; only the latest applies.
    Scanned(u64, ScanResult),
}

pub struct State {
    pub api: Arc<dyn Api>,
    /// Run requests inline instead of on threads (headless fixture scenes).
    pub sync: bool,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    pub waker: Option<Waker>,

    pub tab: Tab,
    pub daemons: Option<Vec<DaemonFile>>,
    /// The selected daemon.
    pub port: Option<u16>,
    pub statuses: BTreeMap<u16, ApiResult<DaemonStatus>>,
    pub servers: Option<ApiResult<Vec<ServerInfo>>>,
    pub auth: Option<ApiResult<Vec<AuthStatus>>>,
    /// Servers with a login or logout in flight.
    pub auth_busy: BTreeSet<String>,
    /// Show header and env values unmasked.
    pub reveal: bool,
    pub connections: Option<ApiResult<Vec<Connection>>>,

    pub tool_server: Option<String>,
    pub tools: Option<ApiResult<Vec<Tool>>>,
    pub connecting: bool,
    pub tool: Option<usize>,
    pub form: Option<Form>,
    pub running: bool,
    pub result: Option<Result<Value, String>>,

    pub activity: ActivityLog,
    pub activity_error: Option<ApiError>,
    pub activity_inflight: bool,
    pub next_activity_at: f64,
    pub filter_server: Option<String>,
    pub filter_kind: Option<String>,

    /// The last failed action, shown until dismissed.
    pub notice: Option<String>,

    pub paths: Paths,
    pub settings: Settings,
    /// Where settings are saved; `None` keeps them in memory (fixtures).
    pub settings_path: Option<PathBuf>,
    /// The last finished scan of the scan folders.
    pub scan: Option<ScanResult>,
    pub scanning: bool,
    scan_gen: u64,
    /// The config picker's list.
    pub configs: Vec<ConfigEntry>,
    /// The active config.
    pub active: Option<ConfigEntry>,
    /// "Add by path" input and its last error.
    pub add_edit: TextEdit,
    pub add_error: Option<String>,
    /// New scan folder input in settings.
    pub scan_edit: TextEdit,
}

impl State {
    pub fn new(api: Arc<dyn Api>, paths: Paths, settings: Settings, settings_path: Option<PathBuf>) -> State {
        let (tx, rx) = channel();
        let mut s = State {
            api,
            sync: false,
            tx,
            rx,
            waker: None,
            tab: Tab::Servers,
            daemons: None,
            port: None,
            statuses: BTreeMap::new(),
            servers: None,
            auth: None,
            auth_busy: BTreeSet::new(),
            reveal: false,
            connections: None,
            tool_server: None,
            tools: None,
            connecting: false,
            tool: None,
            form: None,
            running: false,
            result: None,
            activity: ActivityLog::default(),
            activity_error: None,
            activity_inflight: false,
            next_activity_at: 0.0,
            filter_server: None,
            filter_kind: None,
            notice: None,
            paths,
            settings,
            settings_path,
            scan: None,
            scanning: false,
            scan_gen: 0,
            configs: Vec::new(),
            active: None,
            add_edit: TextEdit::default(),
            add_error: None,
            scan_edit: TextEdit::default(),
        };
        s.rebuild_configs();
        s.active = s.configs.first().cloned();
        s
    }

    /// Loads everything from [`FakeApi`] synchronously, so a headless frame shows data.
    pub fn with_fixtures(legacy: bool) -> State {
        let paths = crate::fixtures::config_tree();
        let settings = crate::fixtures::settings(&paths);
        let mut s = State::new(Arc::new(FakeApi { legacy }), paths, settings, None);
        s.sync = true;
        s.refresh_daemons();
        s.rescan();
        s
    }

    /// Runs `job` against the API off the UI thread; its message lands in [`Self::drain`].
    fn run(&mut self, job: impl FnOnce(&dyn Api) -> Msg + Send + 'static) {
        if self.sync {
            let msg = job(&*self.api);
            self.apply(msg);
            return;
        }
        let (api, tx, waker) = (self.api.clone(), self.tx.clone(), self.waker.clone());
        std::thread::spawn(move || {
            let _ = tx.send(job(&*api));
            if let Some(wake) = waker {
                wake();
            }
        });
    }

    /// Applies every message that has arrived. True when anything did.
    pub fn drain(&mut self) -> bool {
        let mut changed = false;
        while let Ok(msg) = self.rx.try_recv() {
            self.apply(msg);
            changed = true;
        }
        changed
    }

    pub fn refresh_daemons(&mut self) {
        self.run(|api| Msg::Daemons(api.daemons()));
    }

    pub fn select_daemon(&mut self, port: Option<u16>) {
        self.port = port;
        self.servers = None;
        self.auth = None;
        self.auth_busy.clear();
        self.connections = None;
        self.tool_server = None;
        self.tools = None;
        self.clear_tool();
        self.activity.clear();
        self.activity_error = None;
        self.activity_inflight = false;
        self.filter_server = None;
        self.refresh_all();
    }

    pub fn refresh_all(&mut self) {
        self.refresh_statuses();
        self.refresh_servers();
        self.refresh_connections();
        if let Some(server) = self.tool_server.clone() {
            self.refresh_tools(server);
        }
        self.poll_activity();
    }

    /// The refresh a tab needs when it is shown.
    pub fn show_tab(&mut self, tab: Tab) {
        self.tab = tab;
        match tab {
            Tab::Servers => self.refresh_servers(),
            Tab::Daemons => {
                self.refresh_statuses();
                self.refresh_connections();
            }
            Tab::Tools => {
                if self.servers.is_none() {
                    self.refresh_servers();
                }
            }
            Tab::Activity | Tab::Settings => {}
        }
    }

    pub fn refresh_statuses(&mut self) {
        for d in self.daemons.clone().unwrap_or_default() {
            self.run(move |api| Msg::Status(d.port, api.daemon(d.port)));
        }
    }

    pub fn refresh_servers(&mut self) {
        let Some(port) = self.port else { return };
        self.run(move |api| Msg::Servers(port, api.servers(port)));
        self.run(move |api| Msg::Auth(port, api.auth(port)));
    }

    pub fn refresh_connections(&mut self) {
        let Some(port) = self.port else { return };
        self.run(move |api| Msg::Connections(port, api.connections(port)));
    }

    pub fn refresh_tools(&mut self, server: String) {
        let Some(port) = self.port else { return };
        if self.tool_server.as_deref() != Some(&server) {
            self.tool_server = Some(server.clone());
            self.tools = None;
            self.clear_tool();
        }
        self.run(move |api| {
            let tools = api.tools(port, &server);
            Msg::Tools(port, server, tools)
        });
    }

    pub fn login(&mut self, server: String, logout: bool) {
        let Some(port) = self.port else { return };
        self.auth_busy.insert(server.clone());
        self.run(move |api| {
            let r = if logout { api.logout(port, &server) } else { api.login(port, &server) };
            Msg::AuthDone(port, server, r)
        });
    }

    pub fn connect(&mut self, server: String) {
        let Some(port) = self.port else { return };
        self.connecting = true;
        self.run(move |api| {
            let r = api.connect(port, &server);
            Msg::Connected(port, server, r)
        });
    }

    pub fn disconnect(&mut self, id: u64) {
        let Some(port) = self.port else { return };
        self.run(move |api| Msg::Disconnected(port, api.disconnect(port, id)));
    }

    pub fn select_tool(&mut self, index: usize) {
        let Some(Ok(tools)) = &self.tools else { return };
        let Some(tool) = tools.get(index) else { return };
        self.form = Some(Form::from_schema(&tool.input_schema));
        self.tool = Some(index);
        self.result = None;
    }

    fn clear_tool(&mut self) {
        self.tool = None;
        self.form = None;
        self.result = None;
        self.running = false;
    }

    pub fn selected_tool(&self) -> Option<&Tool> {
        match &self.tools {
            Some(Ok(tools)) => self.tool.and_then(|i| tools.get(i)),
            _ => None,
        }
    }

    pub fn execute(&mut self) {
        let (Some(port), Some(server), Some(tool), Some(form)) = (self.port, self.tool_server.clone(), self.selected_tool(), &self.form) else {
            return;
        };
        let tool = tool.name.clone();
        match form.params() {
            Err(msg) => self.result = Some(Err(msg)),
            Ok(params) => {
                self.running = true;
                self.result = None;
                self.run(move |api| Msg::Executed(port, api.execute(port, &server, &tool, params)));
            }
        }
    }

    /// Asks for activity newer than what we hold, unless a poll is in flight or the
    /// daemon has no activity endpoint.
    pub fn poll_activity(&mut self) {
        let Some(port) = self.port else { return };
        if self.activity_inflight || self.activity_error == Some(ApiError::NotAvailable) {
            return;
        }
        self.activity_inflight = true;
        let after = self.activity.last_seq;
        self.run(move |api| Msg::Activity(port, api.activity(port, after)));
    }

    pub fn apply(&mut self, msg: Msg) {
        // Answers for a daemon no longer selected are stale.
        let stale = |port: u16, s: &State| s.port != Some(port);
        match msg {
            Msg::Daemons(list) => {
                let keep = self.port.filter(|p| list.iter().any(|d| d.port == *p));
                let pick = keep.or_else(|| list.first().map(|d| d.port));
                self.statuses.retain(|port, _| list.iter().any(|d| d.port == *port));
                self.daemons = Some(list);
                if pick != self.port || keep.is_none() {
                    self.select_daemon(pick);
                } else {
                    self.refresh_all();
                }
            }
            Msg::Status(port, r) => {
                self.statuses.insert(port, r);
            }
            Msg::Servers(port, r) if !stale(port, self) => self.servers = Some(r),
            Msg::Auth(port, r) if !stale(port, self) => self.auth = Some(r),
            Msg::AuthDone(port, server, r) if !stale(port, self) => {
                self.auth_busy.remove(&server);
                if let Err(e) = r {
                    self.notice = Some(format!("{server}: {e}"));
                }
                self.run(move |api| Msg::Auth(port, api.auth(port)));
            }
            Msg::Connections(port, r) if !stale(port, self) => self.connections = Some(r),
            Msg::Connected(port, server, r) if !stale(port, self) => {
                self.connecting = false;
                if let Err(e) = r {
                    self.notice = Some(format!("Connect {server}: {e}"));
                }
                self.refresh_connections();
                if self.tool_server.as_deref() == Some(&server) {
                    self.refresh_tools(server);
                }
            }
            Msg::Disconnected(port, r) if !stale(port, self) => {
                if let Err(e) = r {
                    self.notice = Some(format!("Disconnect: {e}"));
                }
                self.refresh_connections();
            }
            Msg::Tools(port, server, r) if !stale(port, self) && self.tool_server.as_deref() == Some(&server) => {
                self.tools = Some(r);
            }
            Msg::Executed(port, r) if !stale(port, self) => {
                self.running = false;
                self.result = Some(r.map_err(|e| e.to_string()));
            }
            Msg::Activity(port, r) if !stale(port, self) => {
                self.activity_inflight = false;
                match r {
                    Ok(page) => {
                        self.activity.merge(page);
                        self.activity_error = None;
                    }
                    Err(e) => self.activity_error = Some(e),
                }
            }
            Msg::Scanned(generation, r) if generation == self.scan_gen => {
                self.scan = Some(r);
                self.scanning = false;
                self.rebuild_configs();
            }
            _ => {}
        }
    }

    /// Rescans the scan folders off the UI thread.
    pub fn rescan(&mut self) {
        self.scanning = true;
        self.scan_gen += 1;
        let (generation, roots) = (self.scan_gen, self.settings.scan_folders.clone());
        self.run(move |_| Msg::Scanned(generation, scan::scan(&roots, scan::DEPTH, scan::MAX_DIRS)));
    }

    pub fn rebuild_configs(&mut self) {
        let scanned = self.scan.as_ref().map_or(&[][..], |r| &r.projects[..]);
        self.configs = collect(&self.paths, scanned, &self.settings.recent);
    }

    /// Makes the picker's entry `index` the active config.
    pub fn select_config(&mut self, index: usize) {
        if let Some(entry) = self.configs.get(index).cloned() {
            self.activate(entry);
        }
    }

    fn activate(&mut self, entry: ConfigEntry) {
        self.settings.touch_recent(&entry.target);
        self.save_settings();
        self.active = Some(entry);
    }

    pub fn is_active(&self, entry: &ConfigEntry) -> bool {
        self.active.as_ref().is_some_and(|a| a.sources == entry.sources)
    }

    /// Adds the typed path as a target and makes it active.
    pub fn add_typed_path(&mut self) {
        let input = self.add_edit.text.trim().to_owned();
        if input.is_empty() {
            return;
        }
        let path = self.paths.expand(&input);
        if self.add_path(&path) {
            self.add_edit = TextEdit::default();
        }
    }

    /// Adds a project dir or config file as a target and makes it active.
    pub fn add_path(&mut self, path: &Path) -> bool {
        match Target::from_path(path, &self.paths) {
            Err(e) => {
                self.add_error = Some(e);
                false
            }
            Ok(target) => {
                self.add_error = None;
                let entry = ConfigEntry { sources: target.sources(&self.paths), target };
                self.activate(entry);
                self.rebuild_configs();
                true
            }
        }
    }

    pub fn add_scan_folder(&mut self, path: PathBuf) {
        if !self.settings.scan_folders.contains(&path) {
            self.settings.scan_folders.push(path);
            self.save_settings();
            self.rescan();
        }
    }

    pub fn add_typed_scan_folder(&mut self) {
        let input = self.scan_edit.text.trim().to_owned();
        if !input.is_empty() {
            let path = self.paths.expand(&input);
            self.add_scan_folder(path);
            self.scan_edit = TextEdit::default();
        }
    }

    pub fn remove_scan_folder(&mut self, index: usize) {
        if index < self.settings.scan_folders.len() {
            self.settings.scan_folders.remove(index);
            self.save_settings();
            self.rescan();
        }
    }

    fn save_settings(&mut self) {
        if let Some(path) = &self.settings_path
            && let Err(e) = self.settings.save(path)
        {
            self.notice = Some(format!("Could not save settings: {e}"));
        }
    }

    /// Auth state for an HTTP server, if the daemon reported one.
    pub fn auth_for(&self, server: &str) -> Option<&AuthStatus> {
        match &self.auth {
            Some(Ok(list)) => list.iter().find(|a| a.server == server),
            _ => None,
        }
    }

    /// Server names, for pickers and filters.
    pub fn server_names(&self) -> Vec<String> {
        match &self.servers {
            Some(Ok(list)) => list.iter().map(|s| s.name.clone()).collect(),
            _ => Vec::new(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures;

    #[test]
    fn fixtures_load_the_first_daemon_and_its_data() {
        let s = State::with_fixtures(false);
        assert_eq!(s.port, Some(fixtures::daemons()[0].port));
        assert_eq!(s.statuses.len(), 2);
        assert!(matches!(&s.servers, Some(Ok(v)) if v.len() == 4));
        assert!(s.auth_for("linear").is_some_and(|a| a.logged_in));
        assert_eq!(s.activity.last_seq, Some(6));
    }

    #[test]
    fn legacy_daemon_marks_new_endpoints_unavailable_and_stops_polling() {
        let mut s = State::with_fixtures(true);
        assert_eq!(s.auth, Some(Err(ApiError::NotAvailable)));
        assert_eq!(s.activity_error, Some(ApiError::NotAvailable));
        s.poll_activity();
        assert!(!s.activity_inflight);
    }

    #[test]
    fn stale_replies_for_another_daemon_are_ignored() {
        let mut s = State::with_fixtures(false);
        let before = s.connections.clone();
        s.apply(Msg::Connections(1, Ok(Vec::new())));
        assert_eq!(s.connections, before);
    }

    #[test]
    fn switching_daemons_resets_per_daemon_state() {
        let mut s = State::with_fixtures(false);
        s.refresh_tools("filesystem".into());
        s.select_tool(0);
        assert!(s.form.is_some());
        s.select_daemon(Some(fixtures::daemons()[1].port));
        assert!(s.form.is_none() && s.tool_server.is_none());
        assert_eq!(s.activity.last_seq, Some(6), "refetched for the new daemon");
    }

    #[test]
    fn tools_run_and_missing_params_report_inline() {
        let mut s = State::with_fixtures(false);
        s.refresh_tools("filesystem".into());
        s.select_tool(0);
        s.execute();
        assert_eq!(s.result, Some(Err("path is required".into())));
        s.form.as_mut().unwrap().fields[0].edit = rune::TextEdit::new("/tmp/notes.txt");
        s.execute();
        assert_eq!(s.result, Some(Ok(fixtures::tool_result())));
    }

    #[test]
    fn login_and_logout_clear_busy_and_refetch_auth() {
        let mut s = State::with_fixtures(false);
        s.login("internal-api".into(), false);
        s.login("linear".into(), true);
        assert!(s.auth_busy.is_empty());
        assert!(s.notice.is_none());
        let mut legacy = State::with_fixtures(true);
        legacy.login("linear".into(), true);
        assert!(legacy.notice.as_deref().is_some_and(|n| n.contains("not available")));
    }

    fn names(s: &State) -> Vec<String> {
        s.configs.iter().map(|e| e.target.location(&s.paths)).collect()
    }

    #[test]
    fn fixture_configs_list_user_scanned_and_recent_targets() {
        let s = State::with_fixtures(false);
        assert_eq!(names(&s), ["~/.config/mcpu/config.json", "~/dev/api", "~/dev/infra/tools", "~/dev/web", "~/work/mcpu-ci.json"]);
        assert_eq!(s.active.as_ref().map(|e| &e.target), Some(&Target::User));
        assert!(!s.scanning);
    }

    #[test]
    fn selecting_a_config_makes_it_active_and_recent() {
        let mut s = State::with_fixtures(false);
        s.select_config(3);
        let web = Target::Project(s.paths.home.join("dev/web"));
        assert_eq!(s.active.as_ref().map(|e| &e.target), Some(&web));
        assert_eq!(s.active.as_ref().map(|e| e.sources.len()), Some(3));
        assert_eq!(s.settings.recent.first(), Some(&web));
        assert!(s.is_active(&s.configs[3]) && !s.is_active(&s.configs[0]));
    }

    #[test]
    fn adding_a_path_reports_errors_and_activates_targets() {
        let mut s = State::with_fixtures(false);
        s.add_edit = TextEdit::new("~/dev/notes");
        s.add_typed_path();
        assert!(s.add_error.as_deref().is_some_and(|e| e.contains("No .config/mcpu")));
        assert_eq!(s.add_edit.text, "~/dev/notes", "input kept on error");

        s.add_edit = TextEdit::new("~/dev/notes/README.md");
        s.add_typed_path();
        assert_eq!(s.add_error, None);
        assert!(s.add_edit.text.is_empty());
        let file = Target::File(s.paths.home.join("dev/notes/README.md"));
        assert_eq!(s.active.as_ref().map(|e| &e.target), Some(&file));
        assert!(s.configs.iter().any(|e| e.target == file), "listed under files");
    }

    #[test]
    fn scan_folder_changes_rescan_and_stale_scans_are_ignored() {
        let mut s = State::with_fixtures(false);
        s.remove_scan_folder(0);
        assert_eq!(names(&s), ["~/.config/mcpu/config.json", "~/work/mcpu-ci.json"]);
        s.scan_edit = TextEdit::new("~/dev/infra");
        s.add_typed_scan_folder();
        assert_eq!(names(&s), ["~/.config/mcpu/config.json", "~/dev/infra/tools", "~/work/mcpu-ci.json"]);

        let gen_before = s.scan_gen;
        s.apply(Msg::Scanned(gen_before - 1, ScanResult::default()));
        assert_eq!(s.configs.len(), 3, "an older scan does not replace the latest");
    }

    #[test]
    fn not_connected_server_reports_daemon_error() {
        let mut s = State::with_fixtures(false);
        s.refresh_tools("github".into());
        assert!(matches!(&s.tools, Some(Err(ApiError::Daemon { code, .. })) if code == "NOT_CONNECTED"));
    }
}
