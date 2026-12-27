//! Runs the mcpu CLI for tool listing and calls, in the selected target's directory.
//!
//! - Schemas: `mcpu [--config=<file>] --json info <server>`. (`tools --json` has no schemas.)
//! - Calls: `mcpu [--config=<file>] --json call <server> <tool> --<key>:object=<json> ...`.
//!   The `:object` type makes the CLI `JSON.parse` each value, so any JSON passes through.

use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, OnceLock};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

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

impl Tool {
    /// Whether the tool's name or description holds every word of `query`.
    pub fn matches(&self, query: &str) -> bool {
        crate::search::matches(query, &[&self.name, self.description.as_deref().unwrap_or("")])
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Output {
    pub ok: bool,
    pub stdout: String,
    pub stderr: String,
}

/// Why a run gave no answer.
#[derive(Clone, Debug, PartialEq)]
pub enum Fail {
    Error(String),
    /// Seconds allowed.
    TimedOut(u64),
    Cancelled,
}

impl fmt::Display for Fail {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Fail::Error(e) => f.write_str(e),
            Fail::TimedOut(n) => write!(f, "Timed out after {n} s"),
            Fail::Cancelled => f.write_str("Cancelled"),
        }
    }
}

impl From<String> for Fail {
    fn from(e: String) -> Fail {
        Fail::Error(e)
    }
}

impl From<&str> for Fail {
    fn from(e: &str) -> Fail {
        Fail::Error(e.to_owned())
    }
}

/// How long a run may take, and a flag that cancels it.
#[derive(Clone, Debug)]
pub struct Limit {
    pub timeout: Duration,
    pub cancel: Arc<AtomicBool>,
}

impl Limit {
    pub fn new(timeout: Duration) -> Limit {
        Limit { timeout, cancel: Arc::default() }
    }
}

/// Starts a process and waits for it. Tests swap in a fake.
pub trait Runner: Send + Sync {
    /// `login_env` adds the login shell's environment to the process.
    fn run(&self, program: &Path, args: &[String], cwd: &Path, limit: &Limit, login_env: bool) -> Result<Output, Fail>;
}

const TICK: Duration = Duration::from_millis(20);
/// Between SIGTERM and SIGKILL.
const GRACE: Duration = Duration::from_secs(2);


fn drain(pipe: Option<impl Read + Send + 'static>) -> JoinHandle<String> {
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut p) = pipe {
            let _ = p.read_to_end(&mut buf);
        }
        String::from_utf8_lossy(&buf).into_owned()
    })
}

/// Runs mcpu, with the login shell's environment added when asked. mcpu runs on Node, which
/// needs the shell's settings, such as `NODE_EXTRA_CA_CERTS`, and an app opened from
/// Spotlight or Finder gets launchd's environment instead.
#[derive(Default)]
pub struct LoginEnvRunner(OnceLock<Vec<(String, String)>>);

impl Runner for LoginEnvRunner {
    fn run(&self, program: &Path, args: &[String], cwd: &Path, limit: &Limit, login_env: bool) -> Result<Output, Fail> {
        if !login_env {
            return run_with_env(program, args, cwd, limit, &[]);
        }
        // Read once, on the first run that wants it, which is off the UI thread.
        let env = self.0.get_or_init(|| self::login_env(std::env::var_os("SHELL").as_deref().map(Path::new)));
        run_with_env(program, args, cwd, limit, env)
    }
}

/// `login_env`'s script prints this before the environment, after any startup-file output.
const ENV_MARK: &str = "\0__MCPU_ENV__\0";

/// The environment `shell -lic` sets up, or none if the shell fails or takes over 10 s.
fn login_env(shell: Option<&Path>) -> Vec<(String, String)> {
    let shell = shell.unwrap_or(Path::new("/bin/zsh"));
    let home = std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| "/".into());
    let args = ["-lic".to_owned(), r"printf '\0__MCPU_ENV__\0'; exec /usr/bin/env -0".to_owned()];
    match run_with_env(shell, &args, &home, &Limit::new(Duration::from_secs(10)), &[]) {
        Ok(out) => parse_env(&out.stdout),
        Err(_) => Vec::new(),
    }
}

/// Parses `env -0` output that follows the marker. Startup files may print before it.
fn parse_env(stdout: &str) -> Vec<(String, String)> {
    let Some((_, body)) = stdout.rsplit_once(ENV_MARK) else { return Vec::new() };
    body.split('\0')
        .filter_map(|kv| kv.split_once('='))
        .filter(|(k, _)| !k.is_empty() && !matches!(*k, "PWD" | "OLDPWD" | "SHLVL" | "_"))
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
}

/// Runs `program`, with `env` added to the dashboard's own environment, in its own process
/// group, so a timeout or cancel also stops the stdio servers mcpu started.
fn run_with_env(program: &Path, args: &[String], cwd: &Path, limit: &Limit, env: &[(String, String)]) -> Result<Output, Fail> {
    let mut cmd = Command::new(program);
    cmd.args(args).current_dir(cwd).envs(env.iter().map(|(k, v)| (k, v))).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    let mut child = cmd.spawn().map_err(|e| Fail::Error(format!("Could not run {}: {e}", program.display())))?;
    let (out, err) = (drain(child.stdout.take()), drain(child.stderr.take()));
    let deadline = Instant::now() + limit.timeout;
    let mut status = None;
    // Done when mcpu exited and closed its output.
    let stop = loop {
        if status.is_none() {
            status = child.try_wait().map_err(|e| Fail::Error(format!("Could not wait for {}: {e}", program.display())))?;
        }
        if status.is_some() && out.is_finished() && err.is_finished() {
            break None;
        }
        if limit.cancel.load(Ordering::Relaxed) {
            break Some(Fail::Cancelled);
        }
        if Instant::now() >= deadline {
            break Some(Fail::TimedOut(limit.timeout.as_secs()));
        }
        std::thread::sleep(TICK);
    };
    if let Some(fail) = stop {
        // Readers end once every process holding the pipes is gone.
        stop_group(&mut child);
        return Err(fail);
    }
    let text = |h: JoinHandle<String>| h.join().unwrap_or_default();
    Ok(Output { ok: status.is_some_and(|s| s.success()), stdout: text(out), stderr: text(err) })
}

/// SIGTERM to the child's group, then SIGKILL to whatever is left after [`GRACE`].
#[cfg(unix)]
fn stop_group(child: &mut Child) {
    let group = -(child.id() as libc::pid_t);
    // SAFETY: plain signal sends to a process group we created.
    let alive = || unsafe { libc::kill(group, 0) } == 0;
    unsafe { libc::kill(group, libc::SIGTERM) };
    let end = Instant::now() + GRACE;
    while Instant::now() < end {
        // Reap the leader, so its zombie does not count as alive.
        let _ = child.try_wait();
        if !alive() {
            return;
        }
        std::thread::sleep(TICK);
    }
    unsafe { libc::kill(group, libc::SIGKILL) };
    let _ = child.wait();
}

#[cfg(not(unix))]
fn stop_group(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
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
    /// Give mcpu the login shell's environment.
    pub login_env: bool,
}

impl Cli {
    pub fn new(program: PathBuf, target: &Target, paths: &Paths) -> Cli {
        Cli { program, cwd: target.start_dir(paths), target: target.clone(), login_env: true }
    }

    pub fn tools(&self, runner: &dyn Runner, server: &str, limit: &Limit) -> Result<Vec<Tool>, Fail> {
        let out = runner.run(&self.program, &info_args(&self.target, server), &self.cwd, limit, self.login_env)?;
        if !out.ok {
            return Err(Fail::Error(result_text(&out).unwrap_err()));
        }
        Ok(parse_tools(&out.stdout)?)
    }

    pub fn call(&self, runner: &dyn Runner, server: &str, tool: &str, params: &Value, limit: &Limit) -> Result<String, Fail> {
        let args = call_args(&self.target, server, tool, params)?;
        Ok(result_text(&runner.run(&self.program, &args, &self.cwd, limit, self.login_env)?)?)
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
        fn run(&self, program: &Path, args: &[String], cwd: &Path, _: &Limit, _: bool) -> Result<Output, Fail> {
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
        let l = Limit::new(Duration::from_secs(5));
        let tools = cli.tools(&f, "fs", &l).unwrap();
        assert_eq!(tools[0].name, "read");
        let runs = f.runs.lock().unwrap();
        assert_eq!(runs[0], (PathBuf::from("/opt/mcpu"), vec!["--json".into(), "info".into(), "fs".into()], PathBuf::from("/w/api")));
        drop(runs);

        let f = fake(false, "", "Server \"fs\" not found.\n");
        assert_eq!(cli.tools(&f, "fs", &l).unwrap_err(), "Server \"fs\" not found.".into());
        let f = fake(true, "Hello, Ann!\n", "");
        assert_eq!(cli.call(&f, "demo", "greet", &json!({ "name": "Ann" }), &l).unwrap(), "Hello, Ann!");
        let f = fake(true, r#"{"a":1}"#, "");
        assert_eq!(cli.call(&f, "demo", "x", &json!({}), &l).unwrap(), "{\n  \"a\": 1\n}");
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

    /// A shell script that records its pid and a grandchild's, then waits.
    /// `trap_term` makes the grandchild ignore SIGTERM, so only SIGKILL stops it.
    fn sleeper(root: &Path, trap_term: bool) -> PathBuf {
        let grandchild = if trap_term { "sh -c 'trap \"\" TERM; exec sleep 30' &" } else { "sleep 30 &" };
        let script = root.join("slow.sh");
        let pids = root.join("pids");
        std::fs::write(&script, format!("#!/bin/sh\n{grandchild}\necho \"$$ $!\" > {}\necho started\nsleep 30\n", pids.display())).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        script
    }

    fn pids(root: &Path) -> Vec<i32> {
        let text = std::fs::read_to_string(root.join("pids")).unwrap();
        text.split_whitespace().map(|p| p.parse().unwrap()).collect()
    }

    /// True once every pid is gone, waiting up to a second for launchd/init to reap orphans.
    fn all_gone(pids: &[i32]) -> bool {
        let end = Instant::now() + Duration::from_secs(1);
        loop {
            // SAFETY: signal 0 only checks the pid exists.
            if pids.iter().all(|&p| unsafe { libc::kill(p, 0) } != 0) {
                return true;
            }
            if Instant::now() >= end {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[cfg(unix)]
    #[test]
    fn timeout_kills_the_whole_process_group() {
        let root = crate::targets::tests::temp_dir("cli-timeout");
        let script = sleeper(&root, false);
        let started = Instant::now();
        let r = run_with_env(&script, &[], &root, &Limit::new(Duration::from_secs(1)), &[]);
        assert_eq!(r, Err(Fail::TimedOut(1)));
        assert_eq!(Fail::TimedOut(1).to_string(), "Timed out after 1 s");
        assert!(started.elapsed() < Duration::from_secs(3), "SIGTERM was enough");
        let p = pids(&root);
        assert_eq!(p.len(), 2);
        assert!(all_gone(&p), "child and grandchild stopped");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn cancel_escalates_to_sigkill_for_stubborn_children() {
        let root = crate::targets::tests::temp_dir("cli-cancel");
        let script = sleeper(&root, true);
        let limit = Limit::new(Duration::from_secs(60));
        let flag = limit.cancel.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            flag.store(true, Ordering::Relaxed);
        });
        let started = Instant::now();
        assert_eq!(run_with_env(&script, &[], &root, &limit, &[]), Err(Fail::Cancelled));
        assert!(started.elapsed() >= GRACE, "waited out the grace period");
        assert!(started.elapsed() < Duration::from_secs(10));
        assert!(all_gone(&pids(&root)), "the TERM-ignoring grandchild was killed");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn parse_env_skips_startup_output_and_shell_locals() {
        let out = "Welcome!\n\0__MCPU_ENV__\0HOME=/h\0NODE_EXTRA_CA_CERTS=/c.pem\0OPTS=a=b\0PWD=/x\0SHLVL=2\0_=/usr/bin/env\0";
        let env = parse_env(out);
        let pairs: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        assert_eq!(pairs, [("HOME", "/h"), ("NODE_EXTRA_CA_CERTS", "/c.pem"), ("OPTS", "a=b")]);
        assert!(parse_env("no marker").is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn login_env_reads_the_shell_and_falls_back_to_none() {
        let env = login_env(Some(Path::new("/bin/sh")));
        assert!(env.iter().any(|(k, _)| k == "HOME"), "{env:?}");
        assert!(!env.iter().any(|(k, _)| k == "PWD"));
        assert!(login_env(Some(Path::new("/no/such/shell"))).is_empty());
    }

    #[test]
    fn run_with_env_adds_to_the_environment() {
        let root = crate::targets::tests::temp_dir("cli-env");
        let l = Limit::new(Duration::from_secs(10));
        let env = [("MCPU_DASH_TEST".to_owned(), "from shell".to_owned())];
        let out = run_with_env(Path::new("/bin/sh"), &["-c".into(), r#"printf '%s|%s' "$MCPU_DASH_TEST" "$HOME""#.into()], &root, &l, &env).unwrap();
        assert_eq!(out.stdout, format!("from shell|{}", std::env::var("HOME").unwrap()));
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn quick_runs_return_their_output() {
        let root = crate::targets::tests::temp_dir("cli-quick");
        let l = Limit::new(Duration::from_secs(10));
        let out = run_with_env(Path::new("/bin/sh"), &["-c".into(), "echo hi; echo oops >&2; exit 3".into()], &root, &l, &[]).unwrap();
        assert_eq!(out, Output { ok: false, stdout: "hi\n".into(), stderr: "oops\n".into() });
        assert!(matches!(run_with_env(&root.join("missing"), &[], &root, &l, &[]), Err(Fail::Error(e)) if e.contains("Could not run")));
        std::fs::remove_dir_all(&root).unwrap();
    }
}
