//! mcpu config targets: what a target is, which config files it loads, and the merged
//! list the picker shows.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// `$HOME` and the XDG dirs mcpu uses.
#[derive(Clone, Debug, PartialEq)]
pub struct Paths {
    pub home: PathBuf,
    /// `$XDG_CONFIG_HOME`, default `~/.config`: configs and the OAuth store.
    pub config_home: PathBuf,
    /// `$XDG_STATE_HOME`, default `~/.local/state`: the activity log.
    pub state_home: PathBuf,
    /// `$XDG_DATA_HOME`, default `~/.local/share`: daemon files.
    pub data_home: PathBuf,
}

impl Paths {
    /// The XDG defaults under `home`.
    pub fn for_home(home: PathBuf) -> Paths {
        Paths { config_home: home.join(".config"), state_home: home.join(".local/state"), data_home: home.join(".local/share"), home }
    }

    pub fn from_env() -> Paths {
        let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_default();
        let xdg = |name: &str, default: PathBuf| std::env::var_os(name).filter(|v| !v.is_empty()).map_or(default, PathBuf::from);
        let d = Paths::for_home(home);
        Paths { config_home: xdg("XDG_CONFIG_HOME", d.config_home), state_home: xdg("XDG_STATE_HOME", d.state_home), data_home: xdg("XDG_DATA_HOME", d.data_home), home: d.home }
    }

    pub fn mcpu_state_dir(&self) -> PathBuf {
        self.state_home.join("mcpu")
    }

    pub fn mcpu_data_dir(&self) -> PathBuf {
        self.data_home.join("mcpu")
    }

    pub fn user_config(&self) -> PathBuf {
        self.config_home.join("mcpu").join("config.json")
    }

    /// The dashboard's own settings file.
    pub fn settings_file(&self) -> PathBuf {
        self.config_home.join("mcpu").join("dashboard.json")
    }

    /// `p` with the home dir shown as `~`.
    pub fn tilde(&self, p: &Path) -> String {
        for home in [self.home.clone(), normalize(&self.home)] {
            if home.as_os_str().is_empty() {
                continue;
            }
            if let Ok(rest) = p.strip_prefix(&home) {
                return if rest.as_os_str().is_empty() { "~".to_owned() } else { format!("~/{}", rest.display()) };
            }
        }
        p.display().to_string()
    }

    /// Expands a leading `~`. Relative paths are taken from the home dir.
    pub fn expand(&self, input: &str) -> PathBuf {
        let input = input.trim();
        if input == "~" {
            return self.home.clone();
        }
        if let Some(rest) = input.strip_prefix("~/") {
            return self.home.join(rest);
        }
        let p = PathBuf::from(input);
        if p.is_absolute() { p } else { self.home.join(p) }
    }
}

/// One mcpu config setup the dashboard can pick.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "path", rename_all = "lowercase")]
pub enum Target {
    /// No project: start dir is `$HOME`.
    User,
    /// A directory holding `.config/mcpu/config.json` or `config.local.json`.
    Project(PathBuf),
    /// An explicit config file, passed as `--config`.
    File(PathBuf),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    User,
    Project,
    File,
}

fn project_files(dir: &Path) -> [PathBuf; 2] {
    let base = dir.join(".config").join("mcpu");
    [base.join("config.local.json"), base.join("config.json")]
}

/// Whether `dir` holds a project config.
pub fn has_project_config(dir: &Path) -> bool {
    project_files(dir).iter().any(|f| f.is_file())
}

/// The real path when it resolves, else `p` as given.
pub fn normalize(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

impl Target {
    pub fn kind(&self) -> Kind {
        match self {
            Target::User => Kind::User,
            Target::Project(_) => Kind::Project,
            Target::File(_) => Kind::File,
        }
    }

    /// The dir mcpu runs in for this target.
    pub fn start_dir(&self, paths: &Paths) -> PathBuf {
        match self {
            Target::Project(dir) => dir.clone(),
            Target::User | Target::File(_) => paths.home.clone(),
        }
    }

    /// The files mcpu would try, highest priority first.
    pub fn candidates(&self, paths: &Paths) -> Vec<PathBuf> {
        let mut out = Vec::new();
        if let Target::File(f) = self {
            out.push(f.clone());
        }
        out.extend(project_files(&self.start_dir(paths)));
        out.push(paths.user_config());
        out
    }

    /// The candidates that exist, as real paths, highest priority first, without repeats.
    /// For the user target in `$HOME`, the project and user files can be the same file.
    pub fn sources(&self, paths: &Paths) -> Vec<PathBuf> {
        let mut out: Vec<PathBuf> = Vec::new();
        for f in self.candidates(paths).into_iter().filter(|f| f.is_file()) {
            let f = normalize(&f);
            if !out.contains(&f) {
                out.push(f);
            }
        }
        out
    }

    /// Short name for the picker row.
    pub fn name(&self) -> String {
        match self {
            Target::User => "User config".to_owned(),
            Target::Project(p) | Target::File(p) => p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned()),
        }
    }

    /// The path the row shows under its name.
    pub fn location(&self, paths: &Paths) -> String {
        match self {
            Target::User => paths.tilde(&paths.user_config()),
            Target::Project(p) | Target::File(p) => paths.tilde(p),
        }
    }

    /// A target from a typed or picked path: a dir with a project config, or a file.
    pub fn from_path(path: &Path, paths: &Paths) -> Result<Target, String> {
        if path.is_dir() {
            if has_project_config(path) {
                Ok(Target::Project(normalize(path)))
            } else {
                Err(format!("No .config/mcpu config in {}", paths.tilde(path)))
            }
        } else if path.is_file() {
            Ok(Target::File(normalize(path)))
        } else {
            Err(format!("No such file or folder: {}", paths.tilde(path)))
        }
    }
}

/// A target and the files it loads.
#[derive(Clone, Debug, PartialEq)]
pub struct ConfigEntry {
    pub target: Target,
    pub sources: Vec<PathBuf>,
}

/// The picker list: the user config, then scanned projects, then recent targets.
/// Targets that load the same files are one entry; the first one wins.
/// Sorted by kind, then path.
pub fn collect(paths: &Paths, scanned: &[PathBuf], recent: &[Target]) -> Vec<ConfigEntry> {
    let all = std::iter::once(Target::User).chain(scanned.iter().cloned().map(Target::Project)).chain(recent.iter().cloned());
    let mut out: Vec<ConfigEntry> = Vec::new();
    for target in all {
        let sources = target.sources(paths);
        if !out.iter().any(|e| e.sources == sources) {
            out.push(ConfigEntry { target, sources });
        }
    }
    out.sort_by(|a, b| a.target.kind().cmp(&b.target.kind()).then_with(|| a.target.cmp_path(&b.target)));
    out
}

impl Target {
    fn cmp_path(&self, other: &Target) -> std::cmp::Ordering {
        let path = |t: &Target| match t {
            Target::User => PathBuf::new(),
            Target::Project(p) | Target::File(p) => p.clone(),
        };
        path(self).cmp(&path(other))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A fresh temp dir; removed by the caller.
    pub fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("mcpu-dash-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        normalize(&dir)
    }

    pub fn touch(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, "{}").unwrap();
    }

    fn paths(root: &Path) -> Paths {
        Paths::for_home(root.join("home"))
    }

    #[test]
    fn sources_for_each_target_kind() {
        let root = temp_dir("sources");
        let p = paths(&root);
        let user = p.user_config();
        let api = p.home.join("dev/api");
        let local = api.join(".config/mcpu/config.local.json");
        let shared = api.join(".config/mcpu/config.json");
        let file = p.home.join("dev/tools/mcpu.json");
        for f in [&user, &local, &shared, &file] {
            touch(f);
        }

        // In $HOME the project config.json is the user config: listed once.
        assert_eq!(Target::User.sources(&p), std::slice::from_ref(&user));
        assert_eq!(Target::Project(api.clone()).sources(&p), [local.clone(), shared.clone(), user.clone()]);
        assert_eq!(Target::File(file.clone()).sources(&p), [file.clone(), user.clone()]);

        // Missing files drop out.
        std::fs::remove_file(&local).unwrap();
        assert_eq!(Target::Project(api.clone()).sources(&p), [shared.clone(), user.clone()]);
        std::fs::remove_file(&user).unwrap();
        assert_eq!(Target::Project(api).sources(&p), [shared]);
        assert!(Target::User.sources(&p).is_empty());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn xdg_config_home_moves_the_user_config() {
        let root = temp_dir("xdg");
        let p = Paths { config_home: root.join("xdg"), ..Paths::for_home(root.join("home")) };
        touch(&root.join("xdg/mcpu/config.json"));
        touch(&root.join("home/.config/mcpu/config.json"));
        // $HOME/.config/mcpu/config.json is now only the user target's project file.
        assert_eq!(Target::User.sources(&p), [root.join("home/.config/mcpu/config.json"), root.join("xdg/mcpu/config.json")]);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn collect_dedupes_by_sources_and_groups_by_kind() {
        let root = temp_dir("collect");
        let p = paths(&root);
        touch(&p.user_config());
        let api = p.home.join("dev/api");
        let web = p.home.join("dev/web");
        let empty = p.home.join("dev/empty");
        touch(&api.join(".config/mcpu/config.json"));
        touch(&web.join(".config/mcpu/config.local.json"));
        std::fs::create_dir_all(&empty).unwrap();
        let file = p.home.join("x.json");
        touch(&file);

        let recent = [Target::File(file.clone()), Target::Project(api.clone()), Target::Project(empty)];
        let list = collect(&p, &[web.clone(), api.clone()], &recent);
        let targets: Vec<Target> = list.iter().map(|e| e.target.clone()).collect();
        // `empty` loads only the user config, so it folds into the user entry.
        assert_eq!(targets, [Target::User, Target::Project(api), Target::Project(web), Target::File(file)]);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn from_path_accepts_project_dirs_and_files() {
        let root = temp_dir("from-path");
        let p = paths(&root);
        let api = root.join("api");
        touch(&api.join(".config/mcpu/config.local.json"));
        touch(&root.join("c.json"));
        assert_eq!(Target::from_path(&api, &p), Ok(Target::Project(api.clone())));
        assert_eq!(Target::from_path(&root.join("c.json"), &p), Ok(Target::File(root.join("c.json"))));
        assert!(Target::from_path(&root, &p).unwrap_err().contains("No .config/mcpu"));
        assert!(Target::from_path(&root.join("nope"), &p).unwrap_err().contains("No such"));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn tilde_and_expand() {
        let p = Paths::for_home("/h/me".into());
        assert_eq!(p.tilde(Path::new("/h/me/dev/api")), "~/dev/api");
        assert_eq!(p.tilde(Path::new("/h/me")), "~");
        assert_eq!(p.tilde(Path::new("/opt/x")), "/opt/x");
        assert_eq!(p.expand("~/dev"), PathBuf::from("/h/me/dev"));
        assert_eq!(p.expand(" /opt/x "), PathBuf::from("/opt/x"));
        assert_eq!(p.expand("dev"), PathBuf::from("/h/me/dev"));
    }

    #[test]
    fn target_json_shape() {
        let json = serde_json::to_string(&[Target::User, Target::Project("/a".into()), Target::File("/b.json".into())]).unwrap();
        assert_eq!(json, r#"[{"kind":"user"},{"kind":"project","path":"/a"},{"kind":"file","path":"/b.json"}]"#);
    }
}
