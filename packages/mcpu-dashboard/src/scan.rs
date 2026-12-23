//! Finds project dirs (ones holding `.config/mcpu/config*.json`) under the scan folders.

use std::path::{Path, PathBuf};

use crate::targets::{has_project_config, normalize};

pub const DEPTH: usize = 4;
/// Stop after this many dirs so a huge tree cannot stall the scan.
pub const MAX_DIRS: usize = 20_000;
const SKIP: [&str; 4] = ["node_modules", ".git", "target", "dist"];

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ScanResult {
    /// Sorted, real paths.
    pub projects: Vec<PathBuf>,
    /// The dir limit was hit, so some folders were not looked at.
    pub truncated: bool,
}

fn descend(name: &str) -> bool {
    !SKIP.contains(&name) && (!name.starts_with('.') || name == ".config")
}

/// Walks each root down to `depth` levels below it. Symlinks are not followed.
pub fn scan(roots: &[PathBuf], depth: usize, max_dirs: usize) -> ScanResult {
    let mut out = ScanResult::default();
    let mut seen = 0usize;
    let mut stack: Vec<(PathBuf, usize)> = roots.iter().filter(|r| r.is_dir()).map(|r| (normalize(r), 0)).collect();
    stack.reverse();
    while let Some((dir, level)) = stack.pop() {
        seen += 1;
        if seen > max_dirs {
            out.truncated = true;
            break;
        }
        if has_project_config(&dir) && !out.projects.contains(&dir) {
            out.projects.push(dir.clone());
        }
        if level < depth {
            push_children(&dir, level + 1, &mut stack);
        }
    }
    out.projects.sort();
    out
}

fn push_children(dir: &Path, level: usize, stack: &mut Vec<(PathBuf, usize)>) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for e in entries.flatten() {
        let is_dir = e.file_type().is_ok_and(|t| t.is_dir());
        if is_dir && e.file_name().to_str().is_some_and(descend) {
            stack.push((e.path(), level));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::targets::tests::{temp_dir, touch};

    fn project(root: &Path, rel: &str) -> PathBuf {
        let dir = root.join(rel);
        touch(&dir.join(".config/mcpu/config.json"));
        dir
    }

    #[test]
    fn finds_projects_within_depth_and_skips_ignored_dirs() {
        let root = temp_dir("scan");
        let a = project(&root, "a");
        let deep = project(&root, "x/y/z/w");
        project(&root, "x/y/z/w/too-deep");
        let local = root.join("b/c");
        touch(&local.join(".config/mcpu/config.local.json"));
        for skipped in ["node_modules/m", "n/.git/g", "target/t", "dist/d", ".hidden/h"] {
            project(&root, skipped);
        }
        let in_config = project(&root, "p/.config/nested");

        let r = scan(std::slice::from_ref(&root), DEPTH, MAX_DIRS);
        assert!(!r.truncated);
        let mut want = vec![a, local, in_config, deep];
        want.sort();
        assert_eq!(r.projects, want);

        // Depth 1 sees only direct children.
        assert_eq!(scan(std::slice::from_ref(&root), 1, MAX_DIRS).projects, [root.join("a")]);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn stops_at_the_dir_limit() {
        let root = temp_dir("scan-limit");
        for i in 0..10 {
            std::fs::create_dir_all(root.join(format!("d{i}"))).unwrap();
        }
        let r = scan(std::slice::from_ref(&root), DEPTH, 5);
        assert!(r.truncated);
        assert!(!scan(std::slice::from_ref(&root), DEPTH, 50).truncated);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn missing_roots_are_ignored() {
        assert_eq!(scan(&[PathBuf::from("/nonexistent/mcpu-dash")], DEPTH, MAX_DIRS), ScanResult::default());
    }
}
