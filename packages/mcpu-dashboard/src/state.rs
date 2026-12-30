//! App state, the messages background jobs send back, and how they apply.
//! Everything comes from files and the mcpu CLI; no daemon is involved.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::SystemTime;

use rune::{TextEdit, Waker};

use crate::activity::{self, ActivityEvent, ActivityLog, Cursor};
use crate::cli::{self, Cli, Fail, Limit, Runner, Tool};
use crate::config::{self, Loaded, Login, ServerConfig};
use crate::config_write::WriteError;
use crate::editor::{Deleting, Editor};
use crate::form::Form;
use crate::format::{now_ms, parse_iso};
use crate::oauth::store::{Meta, Store, account_key, normalize_url};
use crate::oauth::{Auth, LoginReq};
use crate::probe::{Probe, Prober};
use crate::scan::{self, ScanResult};
use crate::settings::Settings;
use crate::targets::{ConfigEntry, Paths, Target, collect};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Servers,
    Tools,
    Activity,
    Settings,
}

/// Logins this close to expiry are refreshed automatically.
pub const REFRESH_AHEAD_MS: u64 = 5 * 60_000;
/// How long to wait after a failed automatic refresh.
pub const REFRESH_RETRY_MS: u64 = 5 * 60_000;
/// The least time between two automatic refreshes of one login.
pub const REFRESH_GAP_MS: u64 = 60_000;

/// Whether `url` is an http or https link.
pub fn is_web_link(url: &str) -> bool {
    let lower = url.get(..8).unwrap_or(url).to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

pub const TABS: [(Tab, &str); 4] = [(Tab::Servers, "Servers & auth"), (Tab::Tools, "Tool browser"), (Tab::Activity, "Activity"), (Tab::Settings, "Settings")];

/// The outside world background jobs use: the process runner, OAuth and the auth probe.
pub struct Services {
    pub runner: Box<dyn Runner>,
    pub auth: Box<dyn Auth>,
    pub prober: Box<dyn Prober>,
    /// Opens a URL in the browser.
    pub open: crate::oauth::Opener,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AuthAction {
    Login,
    Refresh,
    Logout,
}

/// What a server's login badge shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LoginState {
    LoggedIn,
    Expired,
    /// The auth probe is running.
    Checking,
    /// The server answers without a login.
    Open,
    Unreachable,
    LoggedOut,
}

/// The Servers view's status filter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ServerFilter {
    LoggedIn,
    /// Not logged in, or the login expired.
    NeedsLogin,
    /// Unreachable, or the last automatic refresh failed.
    Errors,
}

pub const SERVER_FILTERS: [(ServerFilter, &str); 3] = [(ServerFilter::LoggedIn, "Logged in"), (ServerFilter::NeedsLogin, "Needs login"), (ServerFilter::Errors, "Errors")];

/// A login, refresh or logout in flight, by store key.
pub struct AuthJob {
    pub action: AuthAction,
    pub cancel: Arc<AtomicBool>,
    /// The authorization URL, once the browser was opened.
    pub url: Option<String>,
    /// For an automatic refresh, the poll time (ms) it started at.
    pub auto: Option<u64>,
}

/// A background job's answer.
pub enum Msg {
    /// A scan result and the scan's number; only the latest applies.
    Scanned(u64, ScanResult),
    LoginUrl(String, String),
    /// A finished job: its store key, the login's name for notices, and the outcome.
    /// False is a logout the server did not revoke.
    AuthDone(String, String, AuthAction, Result<bool, String>),
    /// A probe result by normalized server URL.
    Probed(String, Probe),
    /// Tool answers carry the tool generation they were asked under.
    Tools(u64, Result<Vec<Tool>, Fail>),
    Called(u64, Result<String, Fail>),
    Activity(Vec<ActivityEvent>, Cursor),
}

/// The Copy button last pressed, by its key and value, and when it stops saying "Copied".
pub struct Copied {
    pub key: String,
    pub value: String,
    /// In app seconds.
    pub until: f64,
}

/// An account's saved logins that the config does not use.
#[derive(Debug, PartialEq)]
pub struct Leftover<'a> {
    pub account: Option<&'a str>,
    pub urls: Vec<&'a str>,
    /// The config still uses the account, only under another URL.
    pub account_used: bool,
}

fn login_req(server: &str, l: &Login) -> LoginReq {
    LoginReq { server: server.to_owned(), url: l.url.to_owned(), account: l.account.map(str::to_owned), oauth: l.oauth.cloned() }
}

/// Sends a message from a job and wakes the UI.
pub struct Post {
    tx: Sender<Msg>,
    waker: Option<Waker>,
}

impl Post {
    pub fn send(&self, msg: Msg) {
        let _ = self.tx.send(msg);
        if let Some(wake) = &self.waker {
            wake();
        }
    }
}

pub struct State {
    pub services: Arc<Services>,
    /// Run jobs inline instead of on threads (headless fixture scenes).
    pub sync: bool,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    pub waker: Option<Waker>,

    pub tab: Tab,
    /// The last failed action, shown until dismissed.
    pub notice: Option<String>,
    /// The last login logged out here but not revoked by its server, shown until dismissed.
    pub unrevoked: Option<String>,
    /// Show header and env values unmasked.
    pub reveal: bool,
    pub copied: Option<Copied>,
    pub server_search: TextEdit,
    pub server_filter: Option<ServerFilter>,
    /// The server being added or edited; it replaces the Servers list while open.
    pub editor: Option<Editor>,
    /// A delete waiting for its confirm.
    pub deleting: Option<Deleting>,

    pub paths: Paths,
    pub settings: Settings,
    /// Where settings are saved; `None` keeps them in memory (fixtures).
    pub settings_path: Option<PathBuf>,
    pub scan: Option<ScanResult>,
    pub scanning: bool,
    scan_gen: u64,
    /// The config picker's list.
    pub configs: Vec<ConfigEntry>,
    pub active: Option<ConfigEntry>,
    pub add_edit: TextEdit,
    pub add_error: Option<String>,
    pub scan_edit: TextEdit,

    /// The active target's merged servers and file errors.
    pub loaded: Loaded,
    pub store: Store,
    /// `oauth.json` entries by key, or why it could not be read.
    pub auth: Result<BTreeMap<String, Meta>, String>,
    auth_mtime: Option<SystemTime>,
    /// The mtime of each config file the active target could load; `None` when missing.
    config_mtimes: Vec<Option<SystemTime>>,
    pub auth_jobs: BTreeMap<String, AuthJob>,
    /// Failed automatic refreshes by store key: when to retry (ms) and why.
    pub(crate) refresh_retry: BTreeMap<String, (u64, String)>,
    /// When each login's last automatic refresh started, in ms.
    refresh_started: BTreeMap<String, u64>,
    /// Auth probes by normalized server URL, kept for the session. `None` while checking.
    pub probes: BTreeMap<String, Option<Probe>>,

    /// The mcpu program, if found.
    pub mcpu: Option<PathBuf>,
    pub mcpu_edit: TextEdit,
    pub tool_server: Option<String>,
    pub tools: Option<Result<Vec<Tool>, Fail>>,
    tools_gen: u64,
    pub tool: Option<usize>,
    pub tool_search: TextEdit,
    pub form: Option<Form>,
    /// Show the whole tool doc, not its collapsed start.
    pub doc_open: bool,
    pub running: bool,
    pub result: Option<Result<String, Fail>>,
    /// Cancels the tool listing or call in flight.
    run_cancel: Option<Arc<AtomicBool>>,
    pub timeout_edit: TextEdit,
    pub timeout_error: Option<String>,

    pub activity: ActivityLog,
    activity_inflight: bool,
    /// When the next activity and `oauth.json` check is due, in app seconds.
    pub next_poll_at: f64,
    pub filter_server: Option<String>,
    pub filter_kind: Option<String>,
    pub activity_search: TextEdit,
}

impl State {
    pub fn new(services: Services, paths: Paths, settings: Settings, settings_path: Option<PathBuf>) -> State {
        let (tx, rx) = channel();
        let mcpu = cli::locate(settings.mcpu.as_deref(), &paths);
        let mcpu_edit = TextEdit::new(settings.mcpu.clone().unwrap_or_default());
        let timeout_edit = TextEdit::new(settings.tool_timeout_secs.map(|n| n.to_string()).unwrap_or_default());
        let mut s = State {
            services: Arc::new(services),
            sync: false,
            tx,
            rx,
            waker: None,
            tab: Tab::Servers,
            notice: None,
            unrevoked: None,
            reveal: false,
            copied: None,
            server_search: TextEdit::default(),
            server_filter: None,
            editor: None,
            deleting: None,
            store: Store::new(&paths.config_home),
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
            loaded: Loaded::default(),
            auth: Ok(BTreeMap::new()),
            auth_mtime: None,
            config_mtimes: Vec::new(),
            auth_jobs: BTreeMap::new(),
            refresh_retry: BTreeMap::new(),
            refresh_started: BTreeMap::new(),
            probes: BTreeMap::new(),
            mcpu,
            mcpu_edit,
            tool_server: None,
            tools: None,
            tools_gen: 0,
            tool: None,
            tool_search: TextEdit::default(),
            form: None,
            doc_open: false,
            running: false,
            result: None,
            run_cancel: None,
            timeout_edit,
            timeout_error: None,
            activity: ActivityLog::default(),
            activity_inflight: false,
            next_poll_at: 0.0,
            filter_server: None,
            filter_kind: None,
            activity_search: TextEdit::default(),
        };
        s.rebuild_configs();
        if let Some(first) = s.configs.first().cloned() {
            s.set_active(first);
        }
        s
    }

    /// Runs `job` off the UI thread; its answer lands in [`Self::drain`].
    fn run(&mut self, job: impl FnOnce(&Services, &Post) -> Msg + Send + 'static) {
        let post = Post { tx: self.tx.clone(), waker: self.waker.clone() };
        if self.sync {
            let msg = job(&self.services, &post);
            self.drain();
            self.apply(msg);
            return;
        }
        let services = self.services.clone();
        std::thread::spawn(move || {
            let msg = job(&services, &post);
            post.send(msg);
        });
    }

    /// Runs jobs inline from now on and drops answers of jobs already started (fixtures).
    pub fn run_inline(&mut self) {
        self.sync = true;
        (self.tx, self.rx) = channel();
        self.probes.clear();
        self.probe_servers();
    }

    /// Whether the Copy button `key` for `value` was just pressed.
    pub fn is_copied(&self, key: &str, value: &str) -> bool {
        self.copied.as_ref().is_some_and(|c| c.key == key && c.value == value)
    }

    /// Ends the "Copied" feedback once due. True when it ended.
    pub fn expire_copied(&mut self, clock: f64) -> bool {
        let due = self.copied.as_ref().is_some_and(|c| clock >= c.until);
        if due {
            self.copied = None;
        }
        due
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

    pub fn show_tab(&mut self, tab: Tab) {
        self.tab = tab;
    }

    /// Collapses the sidebar to a rail of view icons, or expands it. Saved in settings.
    pub fn toggle_sidebar(&mut self) {
        self.settings.sidebar_collapsed = !self.settings.sidebar_collapsed;
        self.save_settings();
    }

    /// Collapses or expands a config picker group. Saved in settings.
    pub fn toggle_group(&mut self, group: &str) {
        if !self.settings.collapsed_groups.remove(group) {
            self.settings.collapsed_groups.insert(group.to_owned());
        }
        self.save_settings();
    }

    pub fn apply(&mut self, msg: Msg) {
        match msg {
            Msg::Scanned(generation, r) if generation == self.scan_gen => {
                self.scan = Some(r);
                self.scanning = false;
                self.rebuild_configs();
            }
            Msg::Scanned(..) => {}
            Msg::LoginUrl(key, url) => {
                if let Some(job) = self.auth_jobs.get_mut(&key) {
                    job.url = Some(url);
                }
            }
            Msg::AuthDone(key, server, action, r) => {
                let auto = self.auth_jobs.remove(&key).and_then(|j| j.auto);
                match (r, auto) {
                    (Ok(revoked), _) => {
                        self.refresh_retry.remove(&key);
                        if action == AuthAction::Logout {
                            self.unrevoked = (!revoked).then_some(server);
                        }
                    }
                    // A failed automatic refresh shows on the server's card, not as a notice.
                    (Err(e), Some(started)) => {
                        self.refresh_retry.insert(key, (started + REFRESH_RETRY_MS, e));
                    }
                    (Err(e), None) => {
                        let what = match action {
                            AuthAction::Login => "login",
                            AuthAction::Refresh => "refresh",
                            AuthAction::Logout => "logout",
                        };
                        self.notice = Some(format!("{server} {what}: {e}"));
                    }
                }
                self.refresh_auth();
                self.notify_daemons();
            }
            Msg::Probed(url, probe) => {
                self.probes.insert(url, Some(probe));
            }
            Msg::Tools(generation, r) if generation == self.tools_gen => {
                self.run_cancel = None;
                self.tools = Some(r);
            }
            Msg::Called(generation, r) if generation == self.tools_gen => {
                self.run_cancel = None;
                self.running = false;
                self.result = Some(r);
            }
            Msg::Tools(..) | Msg::Called(..) => {}
            Msg::Activity(events, cursor) => {
                self.activity_inflight = false;
                self.activity.append(events, cursor);
            }
        }
    }

    // --- Config targets ---

    pub fn rescan(&mut self) {
        self.scanning = true;
        self.scan_gen += 1;
        let (generation, roots) = (self.scan_gen, self.settings.scan_folders.clone());
        self.run(move |_, _| Msg::Scanned(generation, scan::scan(&roots, scan::DEPTH, scan::MAX_DIRS)));
    }

    pub fn rebuild_configs(&mut self) {
        let scanned = self.scan.as_ref().map_or(&[][..], |r| &r.projects[..]);
        self.configs = collect(&self.paths, scanned, &self.settings.recent);
    }

    pub fn select_config(&mut self, index: usize) {
        if let Some(entry) = self.configs.get(index).cloned() {
            self.activate(entry);
        }
    }

    fn activate(&mut self, entry: ConfigEntry) {
        self.settings.touch_recent(&entry.target);
        self.save_settings();
        self.set_active(entry);
    }

    /// Makes `entry` active and loads its servers.
    fn set_active(&mut self, entry: ConfigEntry) {
        self.active = Some(entry);
        self.editor = None;
        self.deleting = None;
        self.drop_tool_server();
        self.reload();
    }

    fn drop_tool_server(&mut self) {
        self.tools_gen += 1;
        self.tool_server = None;
        self.tools = None;
        self.clear_tool();
    }

    /// Re-reads the active target's config files and the OAuth status.
    pub fn reload(&mut self) {
        self.load_config();
        self.refresh_auth();
        self.probe_servers();
    }

    fn config_mtimes(&self) -> Vec<Option<SystemTime>> {
        let files = self.active.as_ref().map(|a| a.target.candidates(&self.paths)).unwrap_or_default();
        files.iter().map(|f| std::fs::metadata(f).and_then(|m| m.modified()).ok()).collect()
    }

    /// Reads the active target's config files. The selected tool server is listed again
    /// when its entry changed, and dropped when it is gone.
    fn load_config(&mut self) {
        self.config_mtimes = self.config_mtimes();
        let Some(active) = &mut self.active else { return };
        active.sources = active.target.sources(&self.paths);
        let loaded = config::load(&active.sources);
        let old = std::mem::replace(&mut self.loaded, loaded);
        if let Some(name) = self.tool_server.clone()
            && old.server(&name) != self.loaded.server(&name)
        {
            if self.loaded.server(&name).is_some() {
                self.refresh_tools(name);
            } else {
                self.drop_tool_server();
            }
        }
    }

    /// Polled: picks up edits to the active target's config files, including files
    /// created or removed.
    pub fn refresh_config_if_changed(&mut self) -> bool {
        if self.config_mtimes() == self.config_mtimes {
            return false;
        }
        self.reload_config();
        true
    }

    /// Reads the config files again, then refreshes the picker and probes new URLs.
    fn reload_config(&mut self) {
        self.load_config();
        self.rebuild_configs();
        self.probe_servers();
    }

    /// Reloads and probes the active target's servers again.
    pub fn refresh(&mut self) {
        self.probes.clear();
        self.rescan();
        self.reload();
    }

    pub fn is_active(&self, entry: &ConfigEntry) -> bool {
        self.active.as_ref().is_some_and(|a| a.sources == entry.sources)
    }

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

    /// Saves the typed mcpu command (empty means `mcpu` on PATH) and looks it up again.
    pub fn save_mcpu(&mut self) {
        let text = self.mcpu_edit.text.trim();
        self.settings.mcpu = (!text.is_empty()).then(|| text.to_owned());
        self.mcpu = cli::locate(self.settings.mcpu.as_deref(), &self.paths);
        self.save_settings();
    }

    /// Saves the typed tool timeout in seconds; empty means the default.
    pub fn save_timeout(&mut self) {
        let text = self.timeout_edit.text.trim();
        if text.is_empty() {
            self.settings.tool_timeout_secs = None;
        } else {
            match text.parse::<u64>() {
                Ok(n) if n > 0 => self.settings.tool_timeout_secs = Some(n),
                _ => {
                    self.timeout_error = Some("Enter a whole number of seconds, 1 or more.".into());
                    return;
                }
            }
        }
        self.timeout_error = None;
        self.save_settings();
    }

    fn save_settings(&mut self) {
        if let Some(path) = &self.settings_path
            && let Err(e) = self.settings.save(path)
        {
            self.notice = Some(format!("Could not save settings: {e}"));
        }
    }

    // --- Editing servers ---

    /// Files a new server can go to: the user config first, then the active target's other files.
    pub fn add_files(&self) -> Vec<PathBuf> {
        let user = crate::targets::normalize(&self.paths.user_config());
        let mut files = vec![user.clone()];
        let others = self.active.as_ref().map_or(&[][..], |a| &a.sources[..]);
        files.extend(others.iter().filter(|f| **f != user).cloned());
        files
    }

    /// Shows or masks secret values, in the list and the editor.
    pub fn toggle_reveal(&mut self) {
        self.reveal = !self.reveal;
        if let Some(e) = &mut self.editor {
            e.mask(!self.reveal);
        }
    }

    fn open_editor(&mut self, ed: Result<Editor, String>) {
        self.deleting = None;
        match ed {
            Ok(mut ed) => {
                ed.mask(!self.reveal);
                self.editor = Some(ed);
            }
            Err(e) => self.notice = Some(e),
        }
    }

    pub fn open_add(&mut self) {
        self.open_editor(Editor::add(self.add_files()));
    }

    pub fn open_edit(&mut self, name: &str) {
        let Some(source) = self.loaded.server(name).map(|s| s.source.clone()) else { return };
        self.open_editor(Editor::edit(name, source));
    }

    /// Checks and writes the open editor's entry, then reloads the config.
    pub fn save_editor(&mut self) {
        let Some(ed) = &mut self.editor else { return };
        let old = ed.original.clone();
        match ed.save() {
            Ok(name) => {
                self.editor = None;
                if let Some(old) = old.filter(|o| *o != name) {
                    self.move_logins(&old, &name);
                }
                self.config_written();
            }
            Err(WriteError::Changed) => {
                ed.error = Some(format!("{} changed on disk since you opened it. The servers were reloaded. Save again to write your version.", self.paths.tilde(ed.path())));
                ed.reread();
                self.reload_config();
            }
            Err(WriteError::Invalid(e) | WriteError::Io(e)) => ed.error = Some(e),
        }
    }

    pub fn ask_delete(&mut self, name: &str) {
        let Some(source) = self.loaded.server(name).map(|s| s.source.clone()) else { return };
        match Deleting::new(name, &source) {
            Ok(d) => self.deleting = Some(d),
            Err(e) => self.notice = Some(e),
        }
    }

    pub fn confirm_delete(&mut self) {
        let Some(d) = &mut self.deleting else { return };
        match d.run() {
            Ok(()) => {
                self.deleting = None;
                self.config_written();
            }
            Err(WriteError::Changed) => {
                d.error = Some(format!("{} changed on disk. The servers were reloaded. Delete again to confirm.", self.paths.tilde(d.path())));
                d.reread();
                self.reload_config();
            }
            Err(WriteError::Invalid(e) | WriteError::Io(e)) => d.error = Some(e),
        }
    }

    /// After a rename: moves the server's OAuth logins and per-login auto-refresh choices.
    fn move_logins(&mut self, old: &str, new: &str) {
        match self.store.rename(old, new) {
            Ok(moved) => {
                let mut changed = false;
                for (from, to) in moved {
                    if let Some(on) = self.settings.auto_refresh_servers.remove(&from) {
                        self.settings.auto_refresh_servers.insert(to, on);
                        changed = true;
                    }
                }
                if changed {
                    self.save_settings();
                }
                self.refresh_auth();
            }
            Err(e) => self.notice = Some(format!("Renamed, but the login was not moved: {e}. Log in again as {new}.")),
        }
    }

    /// After the dashboard wrote a config file: show it and tell daemons.
    fn config_written(&mut self) {
        self.reload_config();
        self.notify_daemons();
    }

    // --- OAuth ---

    /// Re-reads `oauth.json` when it changed. Never reads secrets.
    pub fn refresh_auth(&mut self) {
        self.auth_mtime = std::fs::metadata(self.store.meta_path()).and_then(|m| m.modified()).ok();
        self.auth = self.store.list();
    }

    /// Polled: picks up logins done by the CLI.
    pub fn refresh_auth_if_changed(&mut self) -> bool {
        let mtime = std::fs::metadata(self.store.meta_path()).and_then(|m| m.modified()).ok();
        if mtime == self.auth_mtime {
            return false;
        }
        self.refresh_auth();
        true
    }

    /// Polled with the time in ms: refreshes logins of configured servers that expire within
    /// [`REFRESH_AHEAD_MS`], one job per login, backing off after a failure.
    pub fn auto_refresh(&mut self, now: u64) {
        let due: Vec<LoginReq> = self
            .loaded
            .servers
            .iter()
            .flat_map(|sv| sv.logins().into_iter().map(|l| login_req(&sv.name, &l)))
            .filter(|req| {
                let key = req.key();
                let expires = self.auth_meta(&key).filter(|m| m.logged_in).and_then(|m| parse_iso(m.tokens_expire_at.as_deref()?));
                // Back off after a failure; at most one try a minute for short-lived tokens.
                let waiting = self.refresh_retry.get(&key).is_some_and(|(at, _)| now < *at)
                    || self.refresh_started.get(&key).is_some_and(|at| now < at + REFRESH_GAP_MS);
                let due = expires.is_some_and(|t| t <= now + REFRESH_AHEAD_MS) && self.settings.auto_refresh_for(&key);
                due && !waiting && !self.auth_jobs.contains_key(&key)
            })
            .collect();
        for req in due {
            self.refresh_started.insert(req.key(), now);
            self.start_job(&req.server, req.account.as_deref(), AuthAction::Refresh, Some(now));
        }
    }

    /// Why the last automatic refresh of a login failed, until one succeeds.
    pub fn refresh_failed(&self, key: &str) -> Option<&str> {
        self.refresh_retry.get(key).map(|(_, e)| e.as_str())
    }

    /// Sets the auto-refresh default for logins without their own choice, and saves it.
    pub fn set_auto_refresh_default(&mut self, on: bool) {
        self.settings.auto_refresh = Some(on);
        self.save_settings();
    }

    /// Turns passing the login shell's environment to mcpu on or off, and saves it.
    pub fn set_login_shell_env(&mut self, on: bool) {
        self.settings.login_shell_env = Some(on);
        self.save_settings();
    }

    /// Turns automatic refresh on or off for the login under store key `key`, and saves it.
    pub fn set_auto_refresh(&mut self, key: &str, on: bool) {
        self.settings.auto_refresh_servers.insert(key.to_owned(), on);
        self.save_settings();
    }

    /// The login request for an account the server uses.
    pub fn login_req(&self, server: &str, account: Option<&str>) -> Option<LoginReq> {
        let logins = self.loaded.server(server)?.logins();
        logins.iter().find(|l| l.account == account).map(|l| login_req(server, l))
    }

    /// The `oauth.json` entry under a store key.
    pub fn auth_meta(&self, key: &str) -> Option<&Meta> {
        self.auth.as_ref().ok()?.get(key)
    }

    /// Saved logins of a server that its config does not use, one per account.
    pub fn leftover_logins(&self, server: &ServerConfig) -> Vec<Leftover<'_>> {
        let Ok(auth) = &self.auth else { return Vec::new() };
        let logins = server.logins();
        let keys: Vec<String> = logins.iter().map(|l| account_key(&server.name, l.url, l.account)).collect();
        let mut out: BTreeMap<Option<&str>, Vec<&str>> = BTreeMap::new();
        for (_, m) in auth.iter().filter(|(k, m)| m.server == server.name && m.logged_in && !keys.contains(k)) {
            out.entry(m.account.as_deref()).or_default().push(&m.server_url);
        }
        out.into_iter().map(|(account, urls)| Leftover { account, urls, account_used: logins.iter().any(|l| l.account == account) }).collect()
    }

    /// The state of the login under store key `key`. The probe of `url` only counts when not logged in.
    pub fn login_state(&self, key: &str, url: &str) -> LoginState {
        let meta = self.auth_meta(key).filter(|m| m.logged_in);
        if let Some(m) = meta {
            let expired = m.tokens_expire_at.as_deref().and_then(parse_iso).is_some_and(|t| t <= now_ms());
            return if expired { LoginState::Expired } else { LoginState::LoggedIn };
        }
        match self.probe(url) {
            Some(None) => LoginState::Checking,
            Some(Some(Probe::Open)) => LoginState::Open,
            Some(Some(Probe::Unreachable(_))) => LoginState::Unreachable,
            _ => LoginState::LoggedOut,
        }
    }

    /// Whether the Servers view shows `server` under its search and status filter. One matching
    /// login is enough.
    pub fn server_shown(&self, server: &ServerConfig) -> bool {
        if !crate::search::matches(&self.server_search.text, &[&server.name, &server.target()]) {
            return false;
        }
        let Some(filter) = self.server_filter else { return true };
        server.logins().iter().any(|l| {
            let key = account_key(&server.name, l.url, l.account);
            match (filter, self.login_state(&key, l.url)) {
                (ServerFilter::LoggedIn, state) => state == LoginState::LoggedIn,
                (ServerFilter::NeedsLogin, state) => matches!(state, LoginState::LoggedOut | LoginState::Expired),
                (ServerFilter::Errors, state) => state == LoginState::Unreachable || self.refresh_failed(&key).is_some(),
            }
        })
    }

    /// Probes HTTP servers with an account not logged in and not probed yet, off the UI thread.
    fn probe_servers(&mut self) {
        let urls: Vec<String> = self
            .loaded
            .servers
            .iter()
            .flat_map(|sv| sv.logins().into_iter().map(|l| (account_key(&sv.name, l.url, l.account), l.url)))
            .filter(|(key, _)| !self.auth_meta(key).is_some_and(|m| m.logged_in))
            .map(|(_, url)| url.to_owned())
            .collect();
        for url in urls {
            self.start_probe(&url);
        }
    }

    fn start_probe(&mut self, url: &str) {
        let key = normalize_url(url);
        if self.probes.contains_key(&key) {
            return;
        }
        self.probes.insert(key.clone(), None);
        let url = url.to_owned();
        self.run(move |svc, _| Msg::Probed(key, svc.prober.probe(&url)));
    }

    pub fn retry_probe(&mut self, url: &str) {
        self.probes.remove(&normalize_url(url));
        self.start_probe(url);
    }

    /// `None`: not probed. `Some(None)`: checking.
    pub fn probe(&self, url: &str) -> Option<&Option<Probe>> {
        self.probes.get(&normalize_url(url))
    }

    pub fn start_auth(&mut self, server: &str, account: Option<&str>, action: AuthAction) {
        self.start_job(server, account, action, None);
    }

    /// `auto` is the poll time of an automatic refresh.
    fn start_job(&mut self, server: &str, account: Option<&str>, action: AuthAction, auto: Option<u64>) {
        // An mtime can miss a quick edit: read the config so a login never uses a stale URL.
        self.reload_config();
        // Logout also takes an account the config no longer uses.
        let unused = || {
            let (url, _) = self.loaded.server(server).filter(|_| action == AuthAction::Logout)?.oauth_target()?;
            Some(LoginReq { server: server.to_owned(), url: url.to_owned(), account: account.map(str::to_owned), oauth: None })
        };
        let Some(req) = self.login_req(server, account).or_else(unused) else { return };
        let key = req.key();
        if self.auth_jobs.contains_key(&key) {
            return;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        self.auth_jobs.insert(key.clone(), AuthJob { action, cancel: cancel.clone(), url: None, auto });
        self.run(move |svc, post| {
            let r = match (action, auto) {
                (AuthAction::Login, _) => svc.auth.login(&req, &cancel, &mut |url| post.send(Msg::LoginUrl(key.clone(), url.to_owned()))).map(|()| true),
                (AuthAction::Refresh, Some(now)) => svc.auth.refresh_if_due(&req, now + REFRESH_AHEAD_MS).map(|()| true),
                (AuthAction::Refresh, None) => svc.auth.refresh(&req).map(|()| true),
                (AuthAction::Logout, _) => svc.auth.logout(&req),
            };
            let who = req.account.map_or(req.server.clone(), |a| format!("{} ({a})", req.server));
            Msg::AuthDone(key, who, action, r)
        });
    }

    pub fn cancel_login(&mut self, key: &str) {
        if let Some(job) = self.auth_jobs.get(key) {
            job.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// Tells running daemons to reload, off the UI thread. Best effort.
    fn notify_daemons(&self) {
        let dir = self.paths.mcpu_data_dir();
        std::thread::spawn(move || crate::notify::notify_daemons(&dir));
    }

    /// Opens an http(s) link from a tool doc in the browser; other schemes are ignored.
    pub fn open_link(&mut self, url: &str) {
        if !is_web_link(url) {
            return;
        }
        if let Err(e) = (self.services.open)(url) {
            self.notice = Some(e);
        }
    }

    // --- Tools ---

    fn cli(&self) -> Option<Cli> {
        let cli = Cli::new(self.mcpu.clone()?, &self.active.as_ref()?.target, &self.paths);
        Some(Cli { login_env: self.settings.login_shell_env(), ..cli })
    }

    /// A fresh limit for a new listing or call; any earlier one is cancelled.
    pub(crate) fn limit(&mut self) -> Limit {
        self.stop_run();
        let limit = Limit::new(std::time::Duration::from_secs(self.settings.tool_timeout()));
        self.run_cancel = Some(limit.cancel.clone());
        limit
    }

    fn stop_run(&mut self) {
        if let Some(flag) = self.run_cancel.take() {
            flag.store(true, Ordering::Relaxed);
        }
    }

    /// Cancels the listing or call in flight; its answer comes back as cancelled.
    pub fn cancel_run(&mut self) {
        if let Some(flag) = &self.run_cancel {
            flag.store(true, Ordering::Relaxed);
        }
    }

    pub fn cancelling(&self) -> bool {
        self.run_cancel.as_ref().is_some_and(|f| f.load(Ordering::Relaxed))
    }

    pub fn refresh_tools(&mut self, server: String) {
        self.tools_gen += 1;
        self.tool_server = Some(server.clone());
        self.tools = None;
        self.clear_tool();
        let Some(cli) = self.cli() else {
            self.tools = Some(Err("mcpu was not found. Set its path in Settings.".into()));
            return;
        };
        let (generation, limit) = (self.tools_gen, self.limit());
        self.run(move |svc, _| Msg::Tools(generation, cli.tools(&*svc.runner, &server, &limit)));
    }

    pub fn select_tool(&mut self, index: usize) {
        let Some(Ok(tools)) = &self.tools else { return };
        let Some(tool) = tools.get(index) else { return };
        self.form = Some(Form::from_schema(&tool.input_schema));
        self.tool = Some(index);
        self.doc_open = false;
        self.result = None;
    }

    fn clear_tool(&mut self) {
        self.tool = None;
        self.form = None;
        self.result = None;
        self.running = false;
        self.stop_run();
    }

    pub fn selected_tool(&self) -> Option<&Tool> {
        match &self.tools {
            Some(Ok(tools)) => self.tool.and_then(|i| tools.get(i)),
            _ => None,
        }
    }

    pub fn execute(&mut self) {
        let (Some(cli), Some(server), Some(tool), Some(form)) = (self.cli(), self.tool_server.clone(), self.selected_tool(), &self.form) else {
            return;
        };
        let tool = tool.name.clone();
        match form.params() {
            Err(msg) => self.result = Some(Err(msg.into())),
            Ok(params) => {
                self.running = true;
                self.result = None;
                let (generation, limit) = (self.tools_gen, self.limit());
                self.run(move |svc, _| Msg::Called(generation, cli.call(&*svc.runner, &server, &tool, &params, &limit)));
            }
        }
    }

    // --- Activity ---

    pub fn activity_dir(&self) -> PathBuf {
        self.paths.mcpu_state_dir()
    }

    /// Reads new activity lines unless a read is in flight.
    pub fn poll_activity(&mut self) {
        if self.activity_inflight {
            return;
        }
        self.activity_inflight = true;
        let (dir, cursor) = (self.activity_dir(), self.activity.cursor.clone());
        self.run(move |_, _| {
            let (events, cursor) = activity::read(&dir, &cursor);
            Msg::Activity(events, cursor)
        });
    }

    /// Server names for the tool browser.
    pub fn server_names(&self) -> Vec<String> {
        self.loaded.by_name().into_iter().map(|s| s.name.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixtures;
    use crate::oauth::store::entry_key;
    use rune::TextEdit;

    fn names(s: &State) -> Vec<String> {
        s.configs.iter().map(|e| e.target.location(&s.paths)).collect()
    }

    fn shown(s: &State) -> Vec<&str> {
        s.loaded.servers.iter().filter(|sv| s.server_shown(sv)).map(|sv| sv.name.as_str()).collect()
    }

    #[test]
    fn servers_filter_by_search_and_login_state() {
        let mut s = State::with_fixtures();
        assert_eq!(shown(&s).len(), s.loaded.servers.len());
        s.server_search = TextEdit::new("FIGMA");
        assert_eq!(shown(&s), ["figma", "figma-desktop"], "name");
        s.server_search = TextEdit::new("npx server-filesystem");
        assert_eq!(shown(&s), ["filesystem"], "command and args");
        s.server_search = TextEdit::new("127.0.0.1");
        assert_eq!(shown(&s), ["figma-desktop"], "URL");

        s.server_search = TextEdit::default();
        s.server_filter = Some(ServerFilter::LoggedIn);
        assert_eq!(shown(&s), ["linear"]);
        s.server_filter = Some(ServerFilter::NeedsLogin);
        assert_eq!(shown(&s), ["figma", "notion", "atlassian"], "expired or logged out");
        s.server_filter = Some(ServerFilter::Errors);
        assert_eq!(shown(&s), ["staging"]);
        s.refresh_retry.insert(entry_key("figma", "https://mcp.figma.com/mcp"), (0, "invalid_grant".into()));
        assert_eq!(shown(&s), ["figma", "staging"], "failed automatic refresh");
        s.server_search = TextEdit::new("fig");
        assert_eq!(shown(&s), ["figma"], "search and filter combine");
        assert_eq!(s.login_state(&entry_key("figma-desktop", "http://127.0.0.1:3845/mcp"), "http://127.0.0.1:3845/mcp"), LoginState::Open);
    }

    #[test]
    fn fixtures_load_user_servers_auth_and_activity() {
        let s = State::with_fixtures();
        assert_eq!(s.active.as_ref().map(|e| &e.target), Some(&Target::User));
        assert_eq!(s.server_names(), ["atlassian", "events", "figma", "figma-desktop", "filesystem", "github", "internal-api", "linear", "notion", "staging"], "sorted by name");
        let linear = s.auth_meta(&entry_key("linear", "https://mcp.linear.app/mcp")).unwrap();
        assert!(linear.logged_in);
        assert!(s.login_req("internal-api", None).is_none(), "credential header: no OAuth");
        assert!(s.login_req("events", None).is_none(), "websocket: no OAuth");
        assert!(s.activity.loaded() && s.activity.events.len() == 6);
    }

    #[test]
    fn project_target_merges_its_files_and_reports_bad_ones() {
        let mut s = State::with_fixtures();
        s.select_config(3);
        let web = Target::Project(s.paths.home.join("dev/web"));
        assert_eq!(s.active.as_ref().map(|e| &e.target), Some(&web));
        assert_eq!(s.loaded.errors.len(), 1, "config.json in dev/web is broken");
        assert!(s.loaded.server("web-preview").is_some(), "from config.local.json");
        assert!(s.loaded.server("linear").is_some(), "from the user config");
        assert_eq!(s.settings.recent.first(), Some(&web));
    }

    #[test]
    fn login_and_logout_run_through_auth_and_clear_the_job() {
        let mut s = State::with_fixtures();
        s.start_auth("figma", None, AuthAction::Login);
        assert!(s.auth_jobs.is_empty());
        assert!(s.notice.is_none());
        s.start_auth("linear", None, AuthAction::Logout);
        assert_eq!(s.notice.as_deref(), Some("linear logout: fixture logout failed"));
    }

    #[test]
    fn a_logout_the_server_did_not_revoke_warns() {
        let (mut s, _) = edited_home("unrevoked");
        s.start_auth("linear", None, AuthAction::Login);
        assert_eq!(s.unrevoked, None);
        s.start_auth("linear", None, AuthAction::Logout);
        assert_eq!((s.unrevoked.as_deref(), s.notice.as_deref()), (Some("linear"), None));
    }

    #[test]
    fn tools_list_and_run_through_the_cli() {
        let mut s = State::with_fixtures();
        s.refresh_tools("filesystem".into());
        s.select_tool(0);
        s.execute();
        assert_eq!(s.result, Some(Err("path is required".into())));
        s.form.as_mut().unwrap().fields[0].edit = TextEdit::new("/tmp/notes.txt");
        s.execute();
        assert_eq!(s.result, Some(Ok(fixtures::CALL_OUTPUT.into())));
        s.refresh_tools("github".into());
        assert!(matches!(&s.tools, Some(Err(e)) if e.to_string().contains("failed to start")));

        s.mcpu = None;
        s.refresh_tools("filesystem".into());
        assert!(matches!(&s.tools, Some(Err(e)) if e.to_string().contains("not found")));
    }

    #[test]
    fn stale_tool_answers_are_ignored() {
        let mut s = State::with_fixtures();
        s.refresh_tools("filesystem".into());
        let before = s.tools.clone();
        s.apply(Msg::Tools(0, Ok(Vec::new())));
        assert_eq!(s.tools, before);
    }

    #[test]
    fn adding_a_path_reports_errors_and_activates_targets() {
        let mut s = State::with_fixtures();
        s.add_edit = TextEdit::new("~/dev/notes");
        s.add_typed_path();
        assert!(s.add_error.as_deref().is_some_and(|e| e.contains("No .config/mcpu")));
        assert_eq!(s.add_edit.text, "~/dev/notes", "input kept on error");
        s.add_edit = TextEdit::new("~/work/mcpu-ci.json");
        s.add_typed_path();
        assert_eq!(s.add_error, None);
        assert_eq!(s.active.as_ref().map(|e| &e.target), Some(&Target::File(s.paths.home.join("work/mcpu-ci.json"))));
        assert!(s.loaded.server("ci-runner").is_some());
    }

    #[test]
    fn scan_folder_changes_rescan_and_stale_scans_are_ignored() {
        let mut s = State::with_fixtures();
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
    fn saving_the_mcpu_path_looks_it_up() {
        let mut s = State::with_fixtures();
        s.mcpu_edit = TextEdit::new("~/bin/mcpu");
        s.save_mcpu();
        assert_eq!(s.mcpu, Some(s.paths.home.join("bin/mcpu")));
        assert_eq!(s.settings.mcpu.as_deref(), Some("~/bin/mcpu"));
    }

    #[test]
    fn probes_skip_logged_in_servers_and_are_cached() {
        let mut s = State::with_fixtures();
        let got = |s: &State, url: &str| s.probe(url).cloned();
        assert_eq!(got(&s, "https://mcp.linear.app/mcp"), None, "logged in: no probe");
        assert_eq!(got(&s, "https://mcp.figma.com/mcp"), None, "expired but logged in: no probe");
        assert_eq!(got(&s, "https://mcp.internal.example/mcp"), None, "credential header: no probe");
        assert_eq!(got(&s, "http://127.0.0.1:3845/mcp"), Some(Some(Probe::Open)));
        assert_eq!(got(&s, "https://mcp.notion.com/mcp"), Some(Some(Probe::Login { metadata: None })));
        assert!(matches!(got(&s, "https://mcp.staging.example/mcp"), Some(Some(Probe::Unreachable(_)))));

        // Cached for the session: selecting again keeps the answer.
        s.probes.insert(normalize_url("https://mcp.notion.com/mcp"), Some(Probe::Open));
        s.select_config(3);
        s.select_config(0);
        assert_eq!(got(&s, "https://mcp.notion.com/mcp"), Some(Some(Probe::Open)));
        s.retry_probe("https://mcp.notion.com/mcp");
        assert_eq!(got(&s, "https://mcp.notion.com/mcp"), Some(Some(Probe::Login { metadata: None })));
        s.probes.insert(normalize_url("https://mcp.notion.com/mcp"), Some(Probe::Open));
        s.refresh();
        assert_eq!(got(&s, "https://mcp.notion.com/mcp"), Some(Some(Probe::Login { metadata: None })), "refresh probes again");
    }

    #[test]
    fn timeout_setting_validates_and_feeds_the_limit() {
        let mut s = State::with_fixtures();
        assert_eq!(s.settings.tool_timeout(), crate::settings::DEFAULT_TIMEOUT_SECS);
        s.timeout_edit = TextEdit::new("abc");
        s.save_timeout();
        assert!(s.timeout_error.is_some());
        assert_eq!(s.settings.tool_timeout_secs, None);
        s.timeout_edit = TextEdit::new("0");
        s.save_timeout();
        assert!(s.timeout_error.is_some());
        s.timeout_edit = TextEdit::new(" 45 ");
        s.save_timeout();
        assert_eq!((s.timeout_error.as_deref(), s.settings.tool_timeout()), (None, 45));
        assert_eq!(s.limit().timeout, std::time::Duration::from_secs(45));
        s.timeout_edit = TextEdit::new("");
        s.save_timeout();
        assert_eq!(s.settings.tool_timeout_secs, None);
    }

    #[test]
    fn cancel_flags_the_run_and_a_new_run_cancels_the_old_one() {
        let mut s = State::with_fixtures();
        let first = s.limit();
        assert!(!s.cancelling());
        s.cancel_run();
        assert!(s.cancelling() && first.cancel.load(Ordering::Relaxed));
        let second = s.limit();
        assert!(!s.cancelling());
        s.clear_tool();
        assert!(second.cancel.load(Ordering::Relaxed), "leaving the tool stops its call");

        s.refresh_tools("filesystem".into());
        s.select_tool(0);
        s.running = true;
        let generation = s.tools_gen;
        s.apply(Msg::Called(generation, Err(Fail::TimedOut(45))));
        assert_eq!((s.running, s.result.clone()), (false, Some(Err(Fail::TimedOut(45)))));
    }

    // --- Config files edited on disk ---

    use std::sync::Mutex;

    type Log = Arc<Mutex<Vec<String>>>;

    /// Fixture OAuth that logs each login and automatic refresh; refreshes fail when `fail`.
    struct LoginUrls(Log, bool);

    impl Auth for LoginUrls {
        fn login(&self, req: &LoginReq, _: &AtomicBool, _: &mut dyn FnMut(&str)) -> Result<(), String> {
            self.0.lock().unwrap().push(req.url.clone());
            Ok(())
        }
        fn refresh_if_due(&self, req: &LoginReq, due_by: u64) -> Result<(), String> {
            self.0.lock().unwrap().push(format!("refresh {} by {due_by}", req.key()));
            if self.1 { Err("invalid_grant".into()) } else { Ok(()) }
        }
        fn refresh(&self, _: &LoginReq) -> Result<(), String> {
            Ok(())
        }
        fn logout(&self, _: &LoginReq) -> Result<bool, String> {
            Ok(false)
        }
    }

    /// Writes `text` with an mtime that differs from any earlier write.
    fn write(path: &Path, text: &str, n: u64) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
        let t = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000 + n);
        std::fs::File::options().write(true).open(path).unwrap().set_modified(t).unwrap();
    }

    fn servers(linear: &str) -> String {
        format!(r#"{{ "linear": {{ "url": "{linear}" }}, "notion": {{ "url": "https://mcp.notion.com/mcp" }} }}"#)
    }

    /// A home of its own in the temp dir with the user config, and the URLs logins used.
    fn edited_home(name: &str) -> (State, Log) {
        let home = std::env::temp_dir().join(format!("mcpu-dash-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let paths = Paths::for_home(home);
        write(&paths.user_config(), &servers("https://old.example/mcp"), 1);
        home_state(paths, Settings::default(), false)
    }

    /// A State over `paths` with logging fake OAuth.
    fn home_state(paths: Paths, settings: Settings, fail: bool) -> (State, Log) {
        let logins = Log::default();
        let services = Services {
            runner: Box::new(fixtures::FakeCli),
            auth: Box::new(LoginUrls(logins.clone(), fail)),
            prober: Box::new(fixtures::FakeProber),
            open: Box::new(|_| Ok(())),
        };
        let path = paths.settings_file();
        let mut s = State::new(services, paths, settings, Some(path));
        s.run_inline();
        s.mcpu = Some(PathBuf::from("/usr/local/bin/mcpu"));
        (s, logins)
    }

    fn linear_url(s: &State) -> Option<String> {
        s.login_req("linear", None).map(|r| r.url)
    }

    #[test]
    fn login_reads_the_config_again_first() {
        let (mut s, logins) = edited_home("login");
        write(&s.paths.user_config(), &servers("https://new.example/mcp"), 2);
        s.start_auth("linear", None, AuthAction::Login);
        assert_eq!(*logins.lock().unwrap(), ["https://new.example/mcp"]);
        assert_eq!(linear_url(&s).as_deref(), Some("https://new.example/mcp"));
    }

    #[test]
    fn edited_created_and_removed_config_files_are_picked_up() {
        let (mut s, _) = edited_home("poll");
        assert!(!s.refresh_config_if_changed(), "nothing changed");
        let user = s.paths.user_config();
        write(&user, &servers("https://new.example/mcp"), 2);
        assert!(s.refresh_config_if_changed());
        assert_eq!(linear_url(&s).as_deref(), Some("https://new.example/mcp"));
        assert_eq!(s.probe("https://new.example/mcp"), Some(&Some(Probe::Login { metadata: None })), "new URL probed");
        assert!(!s.refresh_config_if_changed());

        // For the user target, `~/.config/mcpu/config.local.json` is a project file too.
        let local = user.with_file_name("config.local.json");
        write(&local, &servers("https://local.example/mcp"), 3);
        assert!(s.refresh_config_if_changed());
        assert_eq!(linear_url(&s).as_deref(), Some("https://local.example/mcp"));
        std::fs::remove_file(&local).unwrap();
        assert!(s.refresh_config_if_changed());
        assert_eq!(linear_url(&s).as_deref(), Some("https://new.example/mcp"));
    }

    #[test]
    fn a_config_edit_keeps_tools_unless_their_server_changed() {
        let (mut s, _) = edited_home("tools");
        s.refresh_tools("linear".into());
        s.select_tool(0);
        let user = s.paths.user_config();
        write(&user, &servers("https://old.example/mcp").replace("notion.com", "notion.so"), 2);
        assert!(s.refresh_config_if_changed());
        assert!(s.form.is_some(), "another server changed: the tool stays");

        write(&user, &servers("https://new.example/mcp"), 3);
        assert!(s.refresh_config_if_changed());
        assert_eq!(s.tool_server.as_deref(), Some("linear"));
        assert!(s.form.is_none() && matches!(&s.tools, Some(Ok(t)) if !t.is_empty()), "listed again");

        write(&user, r#"{ "notion": { "url": "https://mcp.notion.com/mcp" } }"#, 4);
        assert!(s.refresh_config_if_changed());
        assert_eq!((s.tool_server.as_deref(), s.tools.is_none()), (None, true), "server gone");
    }

    // --- Editing servers ---

    #[test]
    fn renaming_a_server_moves_its_login_and_auto_refresh_choice() {
        let (mut s, _) = edited_home("edit-rename");
        let url = "https://old.example/mcp";
        let (old_key, new_key) = (entry_key("linear", url), entry_key("lin2", url));
        let meta = crate::oauth::store::Meta { server: "linear".into(), server_url: url.into(), ..Default::default() };
        s.store.save(&old_key, meta, crate::oauth::store::Secret::default()).unwrap();
        s.set_auto_refresh(&old_key, false);
        s.open_edit("linear");
        s.editor.as_mut().unwrap().name = TextEdit::new("lin2");
        s.save_editor();
        assert!(s.editor.is_none() && s.loaded.server("lin2").is_some());
        assert!(s.auth_meta(&new_key).is_some_and(|m| m.logged_in), "login moved");
        assert!(s.auth_meta(&old_key).is_none());
        assert_eq!(s.settings.auto_refresh_servers.get(&new_key), Some(&false), "choice moved");
        assert!(!s.settings.auto_refresh_servers.contains_key(&old_key));
    }

    #[test]
    fn saving_an_added_server_writes_the_user_config_and_reloads() {
        let (mut s, _) = edited_home("edit-add");
        let user = s.paths.user_config();
        assert_eq!(s.add_files(), [crate::targets::normalize(&user)], "the user config, even with no project");
        s.open_add();
        let e = s.editor.as_mut().unwrap();
        e.name = TextEdit::new("figma");
        e.url = TextEdit::new("https://mcp.figma.com/mcp");
        s.save_editor();
        assert!(s.editor.is_none(), "closed after saving");
        assert!(s.loaded.server("figma").is_some(), "reloaded");
        assert_eq!(s.probe("https://mcp.figma.com/mcp"), Some(&Some(Probe::Login { metadata: None })), "and probed");
        assert!(crate::config_write::backup_path(&user).exists());
        assert!(!s.refresh_config_if_changed(), "the poll does not reload it again");
    }

    #[test]
    fn a_config_changed_on_disk_is_not_overwritten() {
        let (mut s, _) = edited_home("edit-conflict");
        s.open_edit("linear");
        s.editor.as_mut().unwrap().url = TextEdit::new("https://mine.example/mcp");
        let user = s.paths.user_config();
        write(&user, &servers("https://theirs.example/mcp"), 2);
        s.save_editor();
        let e = s.editor.as_ref().expect("still open");
        assert!(e.error.as_deref().is_some_and(|m| m.contains("changed on disk")), "{:?}", e.error);
        assert_eq!(linear_url(&s).as_deref(), Some("https://theirs.example/mcp"), "reloaded");
        assert!(std::fs::read_to_string(&user).unwrap().contains("theirs"), "not written");
        s.save_editor();
        assert!(s.editor.is_none(), "saving again writes");
        assert_eq!(linear_url(&s).as_deref(), Some("https://mine.example/mcp"));
    }

    #[test]
    fn deleting_asks_first_and_keeps_the_login() {
        let (mut s, _) = refreshing("edit-delete", Settings::default(), false);
        let meta = std::fs::read_to_string(s.store.meta_path()).unwrap();
        s.ask_delete("linear");
        assert!(s.loaded.server("linear").is_some(), "nothing happens before the confirm");
        s.confirm_delete();
        assert!(s.deleting.is_none());
        assert!(s.loaded.server("linear").is_none() && s.loaded.server("notion").is_some());
        assert_eq!(std::fs::read_to_string(s.store.meta_path()).unwrap(), meta, "the OAuth store is untouched");
    }

    #[test]
    fn project_targets_offer_their_files_after_the_user_config() {
        let mut s = State::with_fixtures();
        s.select_config(3);
        let files: Vec<String> = s.add_files().iter().map(|f| s.paths.tilde(f)).collect();
        assert_eq!(files, ["~/.config/mcpu/config.json", "~/dev/web/.config/mcpu/config.local.json", "~/dev/web/.config/mcpu/config.json"]);
        s.open_edit("linear");
        assert!(s.editor.is_some());
        s.select_config(0);
        assert!(s.editor.is_none(), "switching configs closes the editor");
    }

    // --- Automatic refresh, on a fake clock ---

    /// When the fixture logins expire, in ms.
    const T: u64 = 1_800_000_000_000;
    const MIN: u64 = 60_000;
    const LINEAR: &str = "linear@https://old.example/mcp";

    /// `linear` logged in under its configured URL, and `notion` only under an old one.
    fn with_logins(s: &mut State) {
        let entry = |server: &str, url: &str| json!({ "server": server, "serverUrl": url, "loggedIn": true, "tokensExpireAt": crate::format::iso(T), "updatedAt": "" });
        let meta = json!({ "version": 1, "servers": {
            LINEAR: entry("linear", "https://old.example/mcp"),
            "notion@https://old.notion.example/mcp": entry("notion", "https://old.notion.example/mcp"),
        }});
        write(&s.store.meta_path(), &meta.to_string(), 1);
        s.refresh_auth();
    }

    #[test]
    fn accounts_log_in_refresh_and_filter_on_their_own() {
        let mut s = State::with_accounts();
        let url = "https://mcp.atlassian.com/v1/mcp";
        let key = |a| account_key("atlassian", url, Some(a));
        assert_eq!(s.login_state(&key("work"), url), LoginState::LoggedIn);
        assert_eq!(s.login_state(&key("ro"), url), LoginState::Expired);
        assert_eq!(s.login_state(&key("bot"), url), LoginState::LoggedOut);
        assert!(s.probe(url).is_some(), "probed for the account not logged in");
        let ro = s.login_req("atlassian", Some("ro")).unwrap();
        assert_eq!((ro.key(), ro.oauth.map(|o| o.client_id)), (key("ro"), Some("ro-app".into())), "the profile's client");
        assert!(s.login_req("atlassian", None).is_none(), "the default account is not used");

        let left = |account, url, account_used| Leftover { account: Some(account), urls: vec![url], account_used };
        assert_eq!(s.leftover_logins(s.loaded.server("atlassian").unwrap()), [left("old", url, false), left("ro", "https://mcp.atlassian.example/old", true)]);

        for (filter, want) in [(ServerFilter::LoggedIn, &["atlassian"][..]), (ServerFilter::NeedsLogin, &["atlassian", "notion"]), (ServerFilter::Errors, &[])] {
            s.server_filter = Some(filter);
            assert_eq!(shown(&s), want, "{filter:?}");
        }
        s.refresh_retry.insert(key("ro"), (0, "invalid_grant".into()));
        assert_eq!(shown(&s), ["atlassian"], "an extra account's error counts");

        s.start_auth("atlassian", Some("ro"), AuthAction::Logout);
        assert_eq!(s.notice.take().as_deref(), Some("atlassian (ro) logout: fixture logout failed"));
        s.start_auth("atlassian", Some("old"), AuthAction::Logout);
        assert_eq!(s.notice.take().as_deref(), Some("atlassian (old) logout: fixture logout failed"), "an unused account can log out");
        s.start_auth("atlassian", Some("old"), AuthAction::Refresh);
        assert_eq!(s.notice, None, "but nothing else");
    }

    #[test]
    fn auto_refresh_covers_every_account_and_renames_carry_their_choices() {
        let (s, _) = edited_home("auto-accounts");
        let config = r#"{ "linear": { "url": "https://old.example/mcp", "profiles": { "p": { "account": "ro" }, "q": { "account": "ro" }, "r": { "account": "off" } } } }"#;
        write(&s.paths.user_config(), config, 2);
        let (mut s, log) = home_state(s.paths.clone(), Settings::default(), false);
        let keys = [None, Some("ro"), Some("off"), Some("gone")].map(|account| {
            let key = account_key("linear", "https://old.example/mcp", account);
            let meta = Meta { server: "linear".into(), server_url: "https://old.example/mcp".into(), account: account.map(str::to_owned), tokens_expire_at: Some(crate::format::iso(T)), ..Default::default() };
            s.store.save(&key, meta, crate::oauth::store::Secret::default()).unwrap();
            key
        });
        s.refresh_auth();
        s.set_auto_refresh(&keys[2], false);
        s.auto_refresh(T);
        let by = T + REFRESH_AHEAD_MS;
        assert_eq!(take(&log), [format!("refresh {} by {by}", keys[0]), format!("refresh {} by {by}", keys[1])], "once per account the config uses");

        s.open_edit("linear");
        s.editor.as_mut().unwrap().name = TextEdit::new("lin2");
        s.save_editor();
        assert_eq!(s.settings.auto_refresh_servers, BTreeMap::from([("lin2@https://old.example/mcp off".to_owned(), false)]));
        assert!(s.auth_meta("lin2@https://old.example/mcp ro").is_some_and(|m| m.logged_in && m.account.as_deref() == Some("ro")));
    }

    fn refreshing(name: &str, settings: Settings, fail: bool) -> (State, Log) {
        let (s, _) = edited_home(name);
        let (mut s, log) = home_state(s.paths.clone(), settings, fail);
        with_logins(&mut s);
        (s, log)
    }

    fn take(log: &Log) -> Vec<String> {
        std::mem::take(&mut *log.lock().unwrap())
    }

    use serde_json::json;

    #[test]
    fn auto_refresh_runs_near_expiry_only_and_skips_stale_logins() {
        let (mut s, log) = refreshing("auto-near", Settings::default(), false);
        s.auto_refresh(T - 10 * MIN);
        assert!(take(&log).is_empty(), "far from expiry");
        s.auto_refresh(T - 4 * MIN);
        assert_eq!(take(&log), [format!("refresh {LINEAR} by {}", T + MIN)], "near expiry; the old notion URL is skipped");
        s.auto_refresh(T - 4 * MIN + 30_000);
        assert!(take(&log).is_empty(), "at most one try a minute");
        s.auto_refresh(T + 60 * MIN);
        assert_eq!(take(&log).len(), 1, "already expired");

        // One refresh in flight per server.
        s.auth_jobs.insert(LINEAR.into(), AuthJob { action: AuthAction::Refresh, cancel: Arc::default(), url: None, auto: Some(T) });
        s.auto_refresh(T + 62 * MIN);
        assert!(take(&log).is_empty());
    }

    #[test]
    fn auto_refresh_is_off_globally_or_per_login() {
        let off = Settings { auto_refresh: Some(false), ..Settings::default() };
        let (mut s, log) = refreshing("auto-off", off, false);
        s.auto_refresh(T);
        assert!(take(&log).is_empty(), "off");
        s.set_auto_refresh(LINEAR, true);
        s.auto_refresh(T);
        assert_eq!(take(&log).len(), 1, "on for this login while off globally");

        let (mut s, log) = refreshing("auto-per", Settings::default(), false);
        s.set_auto_refresh(LINEAR, false);
        s.auto_refresh(T);
        assert!(take(&log).is_empty(), "off for this login while on globally");

        // The choice is saved and read back after a restart.
        let file = s.paths.settings_file();
        let saved = Settings::load(&file, &s.paths).unwrap();
        assert_eq!(saved.auto_refresh_servers.get(LINEAR), Some(&false));
        let (mut s, log) = home_state(s.paths.clone(), saved, false);
        with_logins(&mut s);
        s.auto_refresh(T);
        assert!(take(&log).is_empty());
    }

    #[test]
    fn a_failed_auto_refresh_backs_off_without_a_notice() {
        let (mut s, log) = refreshing("auto-fail", Settings::default(), true);
        s.auto_refresh(T);
        assert_eq!(take(&log).len(), 1);
        assert_eq!(s.notice, None);
        assert!(s.refresh_failed(LINEAR).is_some_and(|e| e.contains("invalid_grant")));
        s.auto_refresh(T + MIN);
        assert!(take(&log).is_empty(), "backing off");
        s.auto_refresh(T + 5 * MIN);
        assert_eq!(take(&log).len(), 1, "retried after the backoff");
    }
}
