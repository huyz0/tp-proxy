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
    let status = Command::new(bin)
        .args(args)
        .envs(envs.iter().copied())
        .current_dir(dir)
        .status()
        .map_err(|e| format!("failed to spawn `{bin}`: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("`{bin} {}` failed ({status})", args.join(" ")))
    }
}

/// Read a file to a string, naming it in the error.
pub fn read(path: &Path) -> Result<String, String> {
    std::fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))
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

    /// Write `contents` to `root/rel`, creating parent directories.
    pub fn write(root: &Path, rel: &str, contents: &str) {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, contents).unwrap();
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
    fn run_reports_exit_failure() {
        let dir = tempfile::tempdir().unwrap();
        assert!(run(dir.path(), "git", &["--version"], &[]).is_ok());
        let err = run(dir.path(), "git", &["no-such-subcommand"], &[]).unwrap_err();
        assert!(err.contains("failed"), "{err}");
        assert!(run(dir.path(), "definitely-not-a-binary", &[], &[]).is_err());
    }

    #[test]
    fn helpers_find_things_and_name_missing_files() {
        assert!(workspace_root().join("Cargo.toml").is_file());
        assert!(
            read(Path::new("/no/such/file"))
                .unwrap_err()
                .contains("/no/such/file")
        );
    }
}
