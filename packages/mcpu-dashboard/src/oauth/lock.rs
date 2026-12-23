//! The store's write lock, shared with the CLI (`packages/mcpu-cli/src/utils/file-lock.ts`):
//! `oauth.lock` is created exclusively with content `{"pid":<pid>,"ts":<epoch ms>}`.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::format::now_ms;

const STALE_MS: u64 = 30_000;
const RETRY: Duration = Duration::from_millis(25);
const TIMEOUT: Duration = Duration::from_secs(5);

/// A held lock. Dropping it releases the lock, so every error path releases too.
pub struct Lock {
    path: PathBuf,
    content: String,
}

impl Lock {
    pub fn acquire(path: &Path) -> Result<Lock, String> {
        Lock::acquire_with(path, STALE_MS, TIMEOUT)
    }

    pub fn acquire_with(path: &Path, stale_ms: u64, timeout: Duration) -> Result<Lock, String> {
        let fail = |e: std::io::Error| format!("{}: {e}", path.display());
        let mut builder = std::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
        builder.create(path.parent().unwrap_or(Path::new("."))).map_err(fail)?;

        let deadline = Instant::now() + timeout;
        loop {
            let content = format!(r#"{{"pid":{},"ts":{}}}"#, std::process::id(), now_ms());
            let mut opts = std::fs::OpenOptions::new();
            opts.write(true).create_new(true);
            #[cfg(unix)]
            std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
            match opts.open(path) {
                Ok(mut f) => {
                    if let Err(e) = f.write_all(content.as_bytes()) {
                        let _ = std::fs::remove_file(path);
                        return Err(fail(e));
                    }
                    return Ok(Lock { path: path.to_owned(), content });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(fail(e)),
            }

            let Some(existing) = read(path) else { continue };
            if is_stale(path, &existing, stale_ms) {
                // Remove only the lock we judged stale, not one another process just took.
                if read(path).as_deref() == Some(existing.as_str()) {
                    let _ = std::fs::remove_file(path);
                }
                continue;
            }
            if Instant::now() >= deadline {
                return Err(format!("Timed out waiting for lock {}. Remove it if no mcpu process is running.", path.display()));
            }
            std::thread::sleep(RETRY);
        }
    }
}

impl Drop for Lock {
    /// Removes the file only if it still holds our content.
    fn drop(&mut self) {
        if read(&self.path).as_deref() == Some(self.content.as_str()) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

fn read(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

/// Stale when its pid is gone or its ts is too old. Unreadable content goes by mtime.
fn is_stale(path: &Path, content: &str, stale_ms: u64) -> bool {
    let lock: Option<serde_json::Value> = serde_json::from_str(content).ok();
    let field = |k: &str| lock.as_ref().and_then(|l| l.get(k)).and_then(serde_json::Value::as_u64);
    if let (Some(pid), Some(ts)) = (field("pid"), field("ts")) {
        return !pid_alive(pid) || now_ms().saturating_sub(ts) > stale_ms;
    }
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age.as_millis() > u128::from(stale_ms))
}

#[cfg(unix)]
fn pid_alive(pid: u64) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else { return false };
    // SAFETY: signal 0 only checks that the process exists.
    if unsafe { libc::kill(pid, 0) } == 0 {
        return true;
    }
    // EPERM means it exists but belongs to someone else.
    std::io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

#[cfg(not(unix))]
fn pid_alive(_pid: u64) -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::targets::tests::temp_dir;

    fn lock_path(name: &str) -> (PathBuf, PathBuf) {
        let root = temp_dir(name);
        let path = root.join("mcpu").join("oauth.lock");
        (root, path)
    }

    fn content(path: &Path) -> serde_json::Value {
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    /// A pid that is not running: a child that already exited.
    fn dead_pid() -> u64 {
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();
        u64::from(pid)
    }

    #[test]
    fn acquire_writes_pid_and_ts_and_drop_releases() {
        let (root, path) = lock_path("lock-basic");
        let before = now_ms();
        let lock = Lock::acquire(&path).unwrap();
        let c = content(&path);
        assert_eq!(c["pid"].as_u64(), Some(u64::from(std::process::id())));
        assert!(c["ts"].as_u64().unwrap() >= before);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
        }
        drop(lock);
        assert!(!path.exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn second_acquirer_waits_until_release() {
        let (root, path) = lock_path("lock-contend");
        let lock = Lock::acquire(&path).unwrap();
        let p = path.clone();
        let waiter = std::thread::spawn(move || {
            let start = Instant::now();
            let l = Lock::acquire(&p).unwrap();
            (start.elapsed(), l)
        });
        std::thread::sleep(Duration::from_millis(150));
        drop(lock);
        let (waited, l2) = waiter.join().unwrap();
        assert!(waited >= Duration::from_millis(100), "{waited:?}");
        assert!(path.exists());
        drop(l2);
        assert!(!path.exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn times_out_naming_the_lock_file() {
        let (root, path) = lock_path("lock-timeout");
        let _lock = Lock::acquire(&path).unwrap();
        let start = Instant::now();
        let err = Lock::acquire_with(&path, STALE_MS, Duration::from_millis(200)).err().unwrap();
        assert!(start.elapsed() >= Duration::from_millis(200));
        assert!(err.contains(&path.display().to_string()), "{err}");
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn takes_over_a_lock_whose_pid_is_dead() {
        let (root, path) = lock_path("lock-dead");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, format!(r#"{{"pid":{},"ts":{}}}"#, dead_pid(), now_ms())).unwrap();
        let lock = Lock::acquire_with(&path, STALE_MS, Duration::from_millis(200)).unwrap();
        assert_eq!(content(&path)["pid"].as_u64(), Some(u64::from(std::process::id())));
        drop(lock);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn takes_over_a_lock_older_than_30s() {
        let (root, path) = lock_path("lock-old");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, format!(r#"{{"pid":{},"ts":{}}}"#, std::process::id(), now_ms() - 31_000)).unwrap();
        let lock = Lock::acquire_with(&path, STALE_MS, Duration::from_millis(200)).unwrap();
        assert!(content(&path)["ts"].as_u64().unwrap() > now_ms() - 5_000);
        drop(lock);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn judges_unreadable_content_by_mtime() {
        let (root, path) = lock_path("lock-mtime");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "").unwrap();
        assert!(Lock::acquire_with(&path, STALE_MS, Duration::from_millis(100)).is_err());
        // A short stale window stands in for an old mtime.
        std::thread::sleep(Duration::from_millis(20));
        drop(Lock::acquire_with(&path, 10, Duration::from_millis(200)).unwrap());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn release_leaves_a_lock_that_is_no_longer_ours() {
        let (root, path) = lock_path("lock-theirs");
        let lock = Lock::acquire(&path).unwrap();
        let other = format!(r#"{{"pid":{},"ts":1}}"#, std::process::id());
        std::fs::write(&path, &other).unwrap();
        drop(lock);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), other);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
