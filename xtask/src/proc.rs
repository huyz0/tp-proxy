//! Process and filesystem helpers shared by every check.

use std::path::{Path, PathBuf};
use std::process::Command;

/// The result type every check returns: `Err` carries the message printed to
/// the user, which names the file or crate at fault.
pub type Outcome = Result<(), String>;

/// The workspace root, from xtask's own manifest directory.
pub fn workspace_root() -> PathBuf {
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    manifest
        .parent()
        .map_or(manifest.clone(), Path::to_path_buf)
}

/// Run a command in `dir`, inheriting stdio, and fail if it exits non-zero.
pub fn run(dir: &Path, bin: &str, args: &[&str], envs: &[(&str, &str)]) -> Outcome {
    println!("+ {bin} {}", args.join(" "));
    let status = command(dir, bin)
        .args(args)
        .envs(envs.iter().copied())
        .status()
        .map_err(|e| format!("failed to spawn `{bin}`: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("`{bin} {}` failed ({status})", args.join(" ")))
    }
}

/// Run a command in `dir` and return its stdout, failing with its stderr.
pub fn capture(dir: &Path, bin: &str, args: &[&str]) -> Result<String, String> {
    let out = command(dir, bin)
        .args(args)
        .output()
        .map_err(|e| format!("failed to spawn `{bin}`: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "`{bin} {}` failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    String::from_utf8(out.stdout).map_err(|e| format!("`{bin}` printed non-UTF-8: {e}"))
}

/// The repository-local variables git honours (`git rev-parse
/// --local-env-vars`), which pin the repository, index and work tree a child
/// `git` uses. Git exports some of them to hooks (`GIT_DIR`, `GIT_INDEX_FILE`).
/// A real check inherits them on purpose: from the pre-commit hook,
/// `GIT_INDEX_FILE` is the index being committed.
pub const GIT_LOCATION_VARS: &[&str] = &[
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CONFIG",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
    "GIT_OBJECT_DIRECTORY",
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_GRAFT_FILE",
    "GIT_INDEX_FILE",
    "GIT_NO_REPLACE_OBJECTS",
    "GIT_REPLACE_REF_BASE",
    "GIT_PREFIX",
    "GIT_SHALLOW_FILE",
    "GIT_COMMON_DIR",
];

/// A command for `bin` run in `dir`. In a test build the git location
/// variables are removed, so a test that runs `git` in a temporary repository
/// touches that repository and not the one whose hook is running the tests.
/// Without this, `cargo xtask ci` from the pre-commit hook of a linked
/// worktree (which exports `GIT_DIR` and `GIT_INDEX_FILE`) committed the
/// fixtures into the real branch.
pub fn command(dir: &Path, bin: &str) -> Command {
    let mut cmd = Command::new(bin);
    cmd.current_dir(dir);
    if cfg!(test) {
        for var in GIT_LOCATION_VARS {
            cmd.env_remove(var);
        }
    }
    cmd
}

/// Read a file to a string, naming it in the error.
pub fn read(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))
}

/// Whether `bin` is on `PATH`.
pub fn on_path(bin: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join(bin).is_file()))
}

/// Every `.rs` file under `dir`, skipping build output, sorted for stable
/// messages.
pub fn rust_sources(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    walk(dir, &mut out, &|p| p.extension().is_some_and(|e| e == "rs"));
    out.sort();
    out
}

/// Every file under `dir` matching `keep`, skipping `target` and hidden
/// directories.
pub fn walk(dir: &Path, out: &mut Vec<PathBuf>, keep: &dyn Fn(&Path) -> bool) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if path.is_dir() {
            if name != "target" && !name.starts_with('.') {
                walk(&path, out, keep);
            }
        } else if keep(&path) {
            out.push(path);
        }
    }
}

/// `path` relative to `root`, for messages.
pub fn rel(root: &Path, path: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .display()
        .to_string()
        .replace('\\', "/")
}

#[cfg(test)]
pub mod testutil {
    //! Builders for the bad cases each check must be seen failing on.

    use std::path::Path;

    /// Run `git` in `dir` with a fixed identity and no inherited repository
    /// location, returning stdout and panicking with stderr on failure.
    pub fn git(dir: &Path, args: &[&str]) -> String {
        let out = super::command(dir, "git")
            .args(args)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    /// Write `contents` to `root/rel`, creating parent directories.
    pub fn write(root: &Path, rel: &str, contents: &str) {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
    }

    /// A minimal library crate manifest with the given path dependencies.
    pub fn crate_manifest(name: &str, deps: &[(&str, &str)]) -> String {
        let mut s = format!(
            "[package]\nname = \"{name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[dependencies]\n"
        );
        for (dep, path) in deps {
            s.push_str(&format!("{dep} = {{ path = \"{path}\" }}\n"));
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use testutil::write;

    #[test]
    fn rust_sources_skips_target_and_hidden_dirs() {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), "a/src/lib.rs", "");
        write(dir.path(), "a/target/gen.rs", "");
        write(dir.path(), ".hidden/x.rs", "");
        write(dir.path(), "a/README.md", "");
        let found: Vec<_> = rust_sources(dir.path())
            .iter()
            .map(|p| rel(dir.path(), p))
            .collect();
        assert_eq!(found, vec!["a/src/lib.rs"]);
    }

    #[test]
    fn capture_returns_stdout_and_fails_with_stderr() {
        let dir = tempfile::tempdir().unwrap();
        let out = capture(dir.path(), "git", &["--version"]).unwrap();
        assert!(out.starts_with("git version"));
        let err = capture(dir.path(), "git", &["no-such-subcommand"]).unwrap_err();
        assert!(err.contains("no-such-subcommand"), "{err}");
        let err = capture(dir.path(), "definitely-not-a-binary", &[]).unwrap_err();
        assert!(err.contains("failed to spawn"), "{err}");
    }

    #[test]
    fn run_reports_exit_failure() {
        let dir = tempfile::tempdir().unwrap();
        assert!(run(dir.path(), "git", &["--version"], &[]).is_ok());
        let err = run(dir.path(), "git", &["no-such-subcommand"], &[]).unwrap_err();
        assert!(err.contains("failed"), "{err}");
        assert!(run(dir.path(), "definitely-not-a-binary", &[], &[]).is_err());
    }

    /// `command` strips every repository-local variable the installed git
    /// knows, so a test's `git` cannot follow a `GIT_DIR` or `GIT_INDEX_FILE`
    /// inherited from a worktree's hook. This checks the stripping rather than
    /// the inherited path itself, because setting the test process's own
    /// environment races the other tests.
    #[test]
    fn command_strips_every_git_location_var() {
        let dir = tempfile::tempdir().unwrap();
        let known = capture(dir.path(), "git", &["rev-parse", "--local-env-vars"]).unwrap();
        let cmd = command(dir.path(), "git");
        let removed: Vec<_> = cmd
            .get_envs()
            .filter(|(_, v)| v.is_none())
            .map(|(k, _)| k.to_string_lossy().into_owned())
            .collect();
        for var in known.lines() {
            assert!(
                GIT_LOCATION_VARS.contains(&var),
                "{var} is missing from GIT_LOCATION_VARS"
            );
        }
        for var in GIT_LOCATION_VARS {
            assert!(removed.iter().any(|r| r == var), "{var} not removed");
        }
    }

    #[test]
    fn helpers_find_things_and_name_missing_files() {
        assert!(on_path("git"));
        assert!(!on_path("definitely-not-a-binary"));
        assert!(workspace_root().join("Cargo.toml").is_file());
        assert!(
            read(Path::new("/no/such/file"))
                .unwrap_err()
                .contains("/no/such/file")
        );
    }
}
