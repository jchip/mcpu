//! Runs the mcpu CLI for tool listing and calls, in the selected target's directory.
//!
//! - Schemas: `mcpu [--config=<file>] --json info <server>`. (`tools --json` has no schemas.)
//! - Calls: `mcpu [--config=<file>] --json call <server> <tool> --<key>:object=<json> ...`.
//!   The `:object` type makes the CLI `JSON.parse` each value, so any JSON passes through.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::Deserialize;
use serde_json::{Map, Value};

use crate::targets::{Paths, Target};

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Tool {
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub input_schema: Value,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Output {
    pub ok: bool,
    pub stdout: String,
    pub stderr: String,
}

/// Starts a process and waits for it. Tests swap in a fake.
pub trait Runner: Send + Sync {
    fn run(&self, program: &Path, args: &[String], cwd: &Path) -> Result<Output, String>;
}

pub struct ProcessRunner;

impl Runner for ProcessRunner {
    fn run(&self, program: &Path, args: &[String], cwd: &Path) -> Result<Output, String> {
        let out = Command::new(program)
            .args(args)
            .current_dir(cwd)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("Could not run {}: {e}", program.display()))?;
        Ok(Output { ok: out.status.success(), stdout: String::from_utf8_lossy(&out.stdout).into_owned(), stderr: String::from_utf8_lossy(&out.stderr).into_owned() })
    }
}

/// An executable named `name` on `path` (a `PATH`-style list).
pub fn find_on_path(name: &str, path: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    std::env::split_paths(path?).map(|dir| dir.join(name)).find(|p| is_executable(p))
}

fn is_executable(p: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        p.metadata().is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    #[cfg(not(unix))]
    p.is_file()
}

/// The mcpu program: the settings override (`~` expanded), else `mcpu` on `PATH`.
pub fn locate(setting: Option<&str>, paths: &Paths) -> Option<PathBuf> {
    match setting.map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) if s.contains('/') => Some(paths.expand(s)),
        Some(name) => find_on_path(name, std::env::var_os("PATH").as_deref()),
        None => find_on_path("mcpu", std::env::var_os("PATH").as_deref()),
    }
}

/// Global flags go before the command; `call` treats later unknown flags as tool args.
fn global(target: &Target) -> Vec<String> {
    let mut args = Vec::new();
    if let Target::File(f) = target {
        args.push(format!("--config={}", f.display()));
    }
    args.push("--json".into());
    args
}

pub fn info_args(target: &Target, server: &str) -> Vec<String> {
    let mut args = global(target);
    args.extend(["info".to_owned(), server.to_owned()]);
    args
}

pub fn call_args(target: &Target, server: &str, tool: &str, params: &Value) -> Result<Vec<String>, String> {
    let mut args = global(target);
    args.extend(["call".to_owned(), server.to_owned(), tool.to_owned()]);
    let empty = Map::new();
    for (key, value) in params.as_object().unwrap_or(&empty) {
        if key.is_empty() || key.contains(['=', ':']) || key.starts_with('-') {
            return Err(format!("Parameter name \"{key}\" cannot be passed through the mcpu CLI"));
        }
        args.push(format!("--{key}:object={value}"));
    }
    Ok(args)
}

/// Tools from `info --json`: an array, one tool object, or (from cache) an object keyed "0", "1"….
pub fn parse_tools(stdout: &str) -> Result<Vec<Tool>, String> {
    let value: Value = serde_json::from_str(stdout.trim()).map_err(|e| format!("Unexpected output from mcpu info: {e}"))?;
    let items: Vec<Value> = match value {
        Value::Array(a) => a,
        Value::Object(o) if o.contains_key("name") => vec![Value::Object(o)],
        Value::Object(o) => o.into_iter().filter(|(k, _)| k.parse::<usize>().is_ok()).map(|(_, v)| v).collect(),
        _ => Vec::new(),
    };
    items.into_iter().map(|v| serde_json::from_value(v).map_err(|e| format!("Unexpected tool in mcpu info output: {e}"))).collect()
}

/// A finished run as display text: pretty JSON when stdout is JSON. Failures carry stderr.
pub fn result_text(out: &Output) -> Result<String, String> {
    if !out.ok {
        let msg = [out.stderr.trim(), out.stdout.trim()].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n");
        return Err(if msg.is_empty() { "mcpu exited with an error".into() } else { msg });
    }
    let text = out.stdout.trim_end();
    Ok(match serde_json::from_str::<Value>(text) {
        Ok(v @ (Value::Object(_) | Value::Array(_))) => serde_json::to_string_pretty(&v).unwrap_or_else(|_| text.to_owned()),
        _ => text.to_owned(),
    })
}

/// How to run mcpu for one target.
#[derive(Clone)]
pub struct Cli {
    pub program: PathBuf,
    pub target: Target,
    pub cwd: PathBuf,
}

impl Cli {
    pub fn new(program: PathBuf, target: &Target, paths: &Paths) -> Cli {
        Cli { program, cwd: target.start_dir(paths), target: target.clone() }
    }

    pub fn tools(&self, runner: &dyn Runner, server: &str) -> Result<Vec<Tool>, String> {
        let out = runner.run(&self.program, &info_args(&self.target, server), &self.cwd)?;
        if !out.ok {
            return Err(result_text(&out).unwrap_err());
        }
        parse_tools(&out.stdout)
    }

    pub fn call(&self, runner: &dyn Runner, server: &str, tool: &str, params: &Value) -> Result<String, String> {
        let args = call_args(&self.target, server, tool, params)?;
        result_text(&runner.run(&self.program, &args, &self.cwd)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Mutex;

    /// Records each run and answers with a canned output.
    struct Fake {
        runs: Mutex<Vec<(PathBuf, Vec<String>, PathBuf)>>,
        out: Output,
    }

    impl Runner for Fake {
        fn run(&self, program: &Path, args: &[String], cwd: &Path) -> Result<Output, String> {
            self.runs.lock().unwrap().push((program.into(), args.to_vec(), cwd.into()));
            Ok(self.out.clone())
        }
    }

    fn fake(ok: bool, stdout: &str, stderr: &str) -> Fake {
        Fake { runs: Mutex::default(), out: Output { ok, stdout: stdout.into(), stderr: stderr.into() } }
    }

    fn paths() -> Paths {
        Paths::for_home("/h/me".into())
    }

    #[test]
    fn builds_info_and_call_args_per_target() {
        let p = paths();
        let file = Target::File("/w/ci.json".into());
        assert_eq!(info_args(&Target::User, "fs"), ["--json", "info", "fs"]);
        assert_eq!(info_args(&file, "fs"), ["--config=/w/ci.json", "--json", "info", "fs"]);
        let params = json!({ "path": "/tmp/a b=c", "n": 5, "on": false, "list": ["x"], "obj": { "a": null }, "empty": "" });
        assert_eq!(
            call_args(&file, "fs", "read", &params).unwrap(),
            [
                "--config=/w/ci.json",
                "--json",
                "call",
                "fs",
                "read",
                r#"--path:object="/tmp/a b=c""#,
                "--n:object=5",
                "--on:object=false",
                r#"--list:object=["x"]"#,
                r#"--obj:object={"a":null}"#,
                r#"--empty:object="""#
            ]
        );
        assert!(call_args(&file, "fs", "t", &json!({ "a:b": 1 })).is_err());
        assert!(call_args(&file, "fs", "t", &json!({ "a=b": 1 })).is_err());

        let cli = Cli::new("/bin/mcpu".into(), &Target::Project("/w/api".into()), &p);
        assert_eq!(cli.cwd, PathBuf::from("/w/api"), "projects run in their dir");
        assert_eq!(Cli::new("/bin/mcpu".into(), &file, &p).cwd, PathBuf::from("/h/me"), "files run in $HOME");
    }

    #[test]
    fn runs_through_the_runner_with_cwd_and_program() {
        let p = paths();
        let f = fake(true, r#"[{"name":"read","description":"Read","inputSchema":{"type":"object"}}]"#, "");
        let cli = Cli::new("/opt/mcpu".into(), &Target::Project("/w/api".into()), &p);
        let tools = cli.tools(&f, "fs").unwrap();
        assert_eq!(tools[0].name, "read");
        let runs = f.runs.lock().unwrap();
        assert_eq!(runs[0], (PathBuf::from("/opt/mcpu"), vec!["--json".into(), "info".into(), "fs".into()], PathBuf::from("/w/api")));
        drop(runs);

        let f = fake(false, "", "Server \"fs\" not found.\n");
        assert_eq!(cli.tools(&f, "fs").unwrap_err(), "Server \"fs\" not found.");
        let f = fake(true, "Hello, Ann!\n", "");
        assert_eq!(cli.call(&f, "demo", "greet", &json!({ "name": "Ann" })).unwrap(), "Hello, Ann!");
        let f = fake(true, r#"{"a":1}"#, "");
        assert_eq!(cli.call(&f, "demo", "x", &json!({})).unwrap(), "{\n  \"a\": 1\n}");
    }

    #[test]
    fn parses_each_info_shape() {
        let one = r#"{"name":"echo","description":"Echo","inputSchema":{"type":"object"},"_meta":{"fromCache":true}}"#;
        assert_eq!(parse_tools(one).unwrap().len(), 1);
        let cached = r#"{"0":{"name":"a"},"1":{"name":"b","inputSchema":{}},"_meta":{"fromCache":true}}"#;
        assert_eq!(parse_tools(cached).unwrap().iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["a", "b"]);
        assert_eq!(parse_tools("[]").unwrap(), []);
        assert!(parse_tools("No tools").is_err());
    }

    #[test]
    fn finds_mcpu_on_path_or_from_settings() {
        let root = crate::targets::tests::temp_dir("cli-path");
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let exe = bin.join("mcpu");
        std::fs::write(&exe, "#!/bin/sh\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let path = std::env::join_paths([root.join("nope"), bin.clone()]).unwrap();
        assert_eq!(find_on_path("mcpu", Some(&path)), Some(exe));
        assert_eq!(find_on_path("other", Some(&path)), None);
        let p = paths();
        assert_eq!(locate(Some("~/bin/mcpu"), &p), Some(PathBuf::from("/h/me/bin/mcpu")));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
