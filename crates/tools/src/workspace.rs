//! Workspace access shared by the lints and the report harness: the repo
//! root, `cargo metadata`, git identity and the list of Rust sources.

use std::path::{Path, PathBuf};
use std::process::Command;

/// The workspace root: the nearest ancestor of the current directory whose
/// `Cargo.toml` has a `[workspace]` table.
pub fn root() -> Result<PathBuf, String> {
    let cwd = std::env::current_dir().map_err(|e| format!("current directory: {e}"))?;
    let mut dir: &Path = &cwd;
    loop {
        let manifest = dir.join("Cargo.toml");
        if let Ok(text) = std::fs::read_to_string(&manifest)
            && text.lines().any(|l| l.trim() == "[workspace]")
        {
            return Ok(dir.to_path_buf());
        }
        match dir.parent() {
            Some(p) => dir = p,
            None => return Err("no Cargo workspace above the current directory".into()),
        }
    }
}

/// Runs `cargo metadata --format-version 1 --locked --all-features` in `root`
/// and parses it. All features: optional dependencies (the GStreamer crates
/// behind `notele-io`'s `file` feature) are in `Cargo.lock` and in the
/// dependency graph the lints check, so they must be in the metadata too.
pub fn cargo_metadata(root: &Path) -> Result<serde_json::Value, String> {
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let out = Command::new(cargo)
        .args([
            "metadata",
            "--format-version",
            "1",
            "--locked",
            "--all-features",
        ])
        .current_dir(root)
        .output()
        .map_err(|e| format!("running cargo metadata: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    serde_json::from_slice(&out.stdout).map_err(|e| format!("parsing cargo metadata: {e}"))
}

fn git(root: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

/// Git identity of the checkout a report describes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitState {
    /// Full commit id of `HEAD`, or `unknown` outside git.
    pub commit: String,
    /// Tracked files differ from `HEAD`.
    pub dirty: bool,
    /// Tree id of `HEAD` (`git-tree:<id>`), with `+dirty` when dirty.
    pub tree: String,
}

pub fn git_state(root: &Path) -> GitState {
    let commit = git(root, &["rev-parse", "HEAD"]).unwrap_or_else(|| "unknown".into());
    let dirty =
        git(root, &["status", "--porcelain", "--untracked-files=no"]).is_none_or(|s| !s.is_empty());
    let tree = match git(root, &["rev-parse", "HEAD^{tree}"]) {
        Some(t) if dirty => format!("git-tree:{t}+dirty"),
        Some(t) => format!("git-tree:{t}"),
        None => "git-tree:unknown".into(),
    };
    GitState {
        commit,
        dirty,
        tree,
    }
}

/// Tracked files (`git ls-files`), relative to `root`, or every file under
/// `root` (without `.git` and `target`) when git is not available.
pub fn tracked_files(root: &Path) -> Vec<String> {
    if let Some(s) = git(root, &["ls-files"]) {
        return s.lines().map(str::to_owned).collect();
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort();
    out
}

fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        let name = e.file_name();
        if name == ".git" || name == "target" {
            continue;
        }
        if p.is_dir() {
            walk(root, &p, out);
        } else if let Ok(rel) = p.strip_prefix(root) {
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
}

/// One workspace crate directory under `crates/`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CrateDir {
    /// Package name from its `Cargo.toml` (`notele-core`).
    pub name: String,
    /// Directory relative to the root (`crates/core`).
    pub dir: String,
    /// Tracked `.rs` files of the crate, relative to the root.
    pub rust_files: Vec<String>,
}

/// Every crate under `crates/` with its tracked Rust files.
pub fn crate_dirs(root: &Path) -> Result<Vec<CrateDir>, String> {
    let files = tracked_files(root);
    let mut out: Vec<CrateDir> = Vec::new();
    for f in &files {
        let Some(rest) = f.strip_prefix("crates/") else {
            continue;
        };
        let Some((dir, tail)) = rest.split_once('/') else {
            continue;
        };
        if tail != "Cargo.toml" {
            continue;
        }
        let text = std::fs::read_to_string(root.join(f)).map_err(|e| format!("{f}: {e}"))?;
        let name = package_name(&text).ok_or_else(|| format!("{f}: no package name"))?;
        let prefix = format!("crates/{dir}/");
        let rust_files = files
            .iter()
            .filter(|g| g.starts_with(&prefix) && g.ends_with(".rs"))
            .cloned()
            .collect();
        out.push(CrateDir {
            name,
            dir: format!("crates/{dir}"),
            rust_files,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// `name = "..."` from the `[package]` table of a manifest.
pub fn package_name(manifest: &str) -> Option<String> {
    let mut in_package = false;
    for l in manifest.lines() {
        let t = l.trim();
        if t.starts_with('[') {
            in_package = t == "[package]";
            continue;
        }
        if in_package
            && let Some(v) = t.strip_prefix("name")
            && let Some(v) = v.trim_start().strip_prefix('=')
        {
            return Some(v.trim().trim_matches('"').to_owned());
        }
    }
    None
}

/// A test-only source file by path: under a `tests/` or `benches/`
/// directory, or named `tests.rs`.
pub fn is_test_path(path: &str) -> bool {
    path.split('/').any(|c| c == "tests" || c == "benches") || path.ends_with("/tests.rs")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_name_reads_only_the_package_table() {
        let m = "[workspace]\nname = \"no\"\n[package]\nname = \"notele-x\"\n[dependencies]\nname = \"no\"\n";
        assert_eq!(package_name(m), Some("notele-x".into()));
        assert_eq!(package_name("[dependencies]\nname = \"x\""), None);
    }

    #[test]
    fn test_paths() {
        assert!(is_test_path("crates/core/tests/proj.rs"));
        assert!(is_test_path("crates/core/src/tests.rs"));
        assert!(!is_test_path("crates/core/src/testsuite.rs"));
        assert!(!is_test_path("crates/core/src/lib.rs"));
    }

    #[test]
    fn this_workspace_is_found_and_lists_its_crates() {
        let root = root().unwrap();
        let crates = crate_dirs(&root).unwrap();
        let names: Vec<&str> = crates.iter().map(|c| c.name.as_str()).collect();
        assert!(names.contains(&"notele-core") && names.contains(&"notele-tools"));
    }
}
