//! Dashboard settings in `$XDG_CONFIG_HOME/mcpu/dashboard.json`.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::targets::{Paths, Target};

const MAX_RECENT: usize = 20;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub scan_folders: Vec<PathBuf>,
    /// Most recent first.
    pub recent: Vec<Target>,
    /// The mcpu program; unset means `mcpu` on `PATH`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mcpu: Option<String>,
    /// Seconds a tool listing or call may take; unset means [`DEFAULT_TIMEOUT_SECS`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tool_timeout_secs: Option<u64>,
    /// Refresh logins before they expire; unset means on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub auto_refresh: Option<bool>,
    /// Per-login choices by store key (`<server>@<normalizedUrl>[ <account>]`); they override `auto_refresh`.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub auto_refresh_servers: BTreeMap<String, bool>,
    /// Give mcpu the login shell's environment; unset means on.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub login_shell_env: Option<bool>,
    /// The sidebar shows only a rail of view icons.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub sidebar_collapsed: bool,
    /// Config picker groups shown collapsed: `user`, `projects` or `files`.
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    pub collapsed_groups: BTreeSet<String>,
}

pub const DEFAULT_TIMEOUT_SECS: u64 = 120;

impl Settings {
    pub fn defaults(paths: &Paths) -> Settings {
        Settings { scan_folders: vec![paths.home.join("dev")], ..Settings::default() }
    }

    /// The global auto-refresh default.
    pub fn auto_refresh(&self) -> bool {
        self.auto_refresh.unwrap_or(true)
    }

    /// Whether the login under store key `key` refreshes automatically.
    pub fn auto_refresh_for(&self, key: &str) -> bool {
        self.auto_refresh_servers.get(key).copied().unwrap_or_else(|| self.auto_refresh())
    }

    /// Whether mcpu gets the login shell's environment.
    pub fn login_shell_env(&self) -> bool {
        self.login_shell_env.unwrap_or(true)
    }

    pub fn tool_timeout(&self) -> u64 {
        self.tool_timeout_secs.unwrap_or(DEFAULT_TIMEOUT_SECS)
    }

    /// A missing file gives the defaults.
    pub fn load(file: &Path, paths: &Paths) -> Result<Settings, String> {
        match std::fs::read_to_string(file) {
            Ok(text) => serde_json::from_str(&text).map_err(|e| format!("{}: {e}", file.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Settings::defaults(paths)),
            Err(e) => Err(format!("{}: {e}", file.display())),
        }
    }

    pub fn save(&self, file: &Path) -> Result<(), String> {
        let fail = |e: std::io::Error| format!("{}: {e}", file.display());
        if let Some(dir) = file.parent() {
            std::fs::create_dir_all(dir).map_err(fail)?;
        }
        let tmp = file.with_extension("json.tmp");
        let text = serde_json::to_string_pretty(self).map_err(|e| e.to_string())? + "\n";
        std::fs::write(&tmp, text).map_err(fail)?;
        std::fs::rename(&tmp, file).map_err(fail)
    }

    /// Moves `target` to the front of the recent list. The user target is always listed,
    /// so it is not kept.
    pub fn touch_recent(&mut self, target: &Target) {
        if *target == Target::User {
            return;
        }
        self.recent.retain(|t| t != target);
        self.recent.insert(0, target.clone());
        self.recent.truncate(MAX_RECENT);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::targets::tests::temp_dir;

    #[test]
    fn save_and_load_round_trip() {
        let root = temp_dir("settings");
        let paths = Paths { config_home: root.join("cfg"), ..Paths::for_home(root.clone()) };
        let file = paths.settings_file();
        assert_eq!(Settings::load(&file, &paths), Ok(Settings::defaults(&paths)), "missing file gives defaults");

        let mut s = Settings::defaults(&paths);
        s.scan_folders.push("/work".into());
        s.touch_recent(&Target::Project("/a".into()));
        s.touch_recent(&Target::File("/b.json".into()));
        s.tool_timeout_secs = Some(30);
        s.auto_refresh = Some(false);
        s.auto_refresh_servers.insert("linear@https://mcp.linear.app/mcp".into(), true);
        s.sidebar_collapsed = true;
        s.collapsed_groups.insert("projects".into());
        s.save(&file).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains(r#""autoRefresh": false"#) && text.contains(r#""autoRefreshServers""#), "{text}");
        assert!(std::fs::read_to_string(&file).unwrap().contains(r#""toolTimeoutSecs": 30"#));
        assert_eq!(Settings::load(&file, &paths), Ok(s));

        std::fs::write(&file, "{ nope").unwrap();
        assert!(Settings::load(&file, &paths).is_err());
        std::fs::write(&file, r#"{ "recent": [] }"#).unwrap();
        assert_eq!(Settings::load(&file, &paths), Ok(Settings::default()), "missing fields are empty");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn recent_is_most_recent_first_without_repeats() {
        let mut s = Settings::default();
        let a = Target::Project("/a".into());
        let b = Target::File("/b.json".into());
        s.touch_recent(&a);
        s.touch_recent(&b);
        s.touch_recent(&a);
        s.touch_recent(&Target::User);
        assert_eq!(s.recent, [a, b]);
        for i in 0..30 {
            s.touch_recent(&Target::Project(format!("/p{i}").into()));
        }
        assert_eq!(s.recent.len(), MAX_RECENT);
    }
}
