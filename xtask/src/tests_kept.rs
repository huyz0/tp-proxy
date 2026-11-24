//! `xtask tests-kept`: a test that disappears needs a `Removes-test: <name>`
//! line in a commit message, so deleting a failing test is never silent.
//!
//! Tests are matched by function name across the tree, so moving a test to
//! another file is not a removal.

use std::collections::BTreeMap;
use std::path::Path;

use crate::proc::{Outcome, capture};

/// The tree to compare against the base.
#[derive(Debug, Clone)]
pub enum Head {
    /// A committed revision; messages come from `base..rev`.
    Rev(String),
    /// The index, for the commit-msg hook: the commit being made.
    Index,
}

/// Attributes that mark a test function.
const TEST_ATTRS: &[&str] = &["#[test]", "#[tokio::test", "#[rstest", "#[test_case"];

/// The trailer that names a deliberately removed test.
pub const TRAILER: &str = "Removes-test:";

/// The trailer that names a test deliberately `#[ignore]`d or `cfg`'d out.
pub const IGNORE_TRAILER: &str = "Ignores-test:";

/// Compare `base` with `head`. `message` is the text of the commit being made,
/// if any, and its `Removes-test:` lines count too.
pub fn check(root: &Path, base: &str, head: &Head, message: Option<&str>) -> Outcome {
    let before = tests_at(root, &Source::Rev(base))?;
    let after = match head {
        Head::Rev(r) => tests_at(root, &Source::Rev(r))?,
        Head::Index => tests_at(root, &Source::Index)?,
    };
    let range = match head {
        Head::Rev(r) => format!("{base}..{r}"),
        Head::Index => format!("{base}..HEAD"),
    };
    let mut messages = capture(root, "git", &["log", "--format=%B", &range])?;
    if let Some(m) = message {
        messages.push('\n');
        messages.push_str(m);
    }
    let removed_ok = declared(&messages, TRAILER);
    let ignored_ok = declared(&messages, IGNORE_TRAILER);
    let mut missing = Vec::new();
    for (name, (all, active)) in &before {
        let (all_now, active_now) = after.get(name).copied().unwrap_or((0, 0));
        if all_now < *all && !removed_ok.contains(name) {
            missing.push(format!("{name} (removed; needs `{TRAILER} {name}`)"));
        } else if active_now < *active && !ignored_ok.contains(name) && !removed_ok.contains(name) {
            missing.push(format!(
                "{name} (now ignored or cfg'd out; needs `{IGNORE_TRAILER} {name}`)"
            ));
        }
    }
    if missing.is_empty() {
        println!("tests-kept: no test removed since {base} without a `{TRAILER}` line");
        Ok(())
    } else {
        Err(format!(
            "tests-kept: tests removed or silenced since {base} without saying so in a commit message:\n  {}",
            missing.join("\n  ")
        ))
    }
}

/// The default base: where this branch left `origin/main`, or `None` when
/// there is no such ref (a fresh clone of a fork, or `main` itself).
pub fn default_base(root: &Path) -> Option<String> {
    let base = merge_base(root)?;
    let head = capture(root, "git", &["rev-parse", "HEAD"]).ok()?;
    (base != head.trim()).then_some(base)
}

/// Where `HEAD` left `origin/main`, even when that is `HEAD` itself: the base
/// for a commit about to be made.
pub fn merge_base(root: &Path) -> Option<String> {
    let base = capture(root, "git", &["merge-base", "HEAD", "origin/main"]).ok()?;
    Some(base.trim().to_owned())
}

enum Source<'a> {
    Rev(&'a str),
    Index,
}

/// Per name: how many tests exist, and how many of them run.
type Counts = BTreeMap<String, (usize, usize)>;

fn tests_at(root: &Path, source: &Source<'_>) -> Result<Counts, String> {
    let files = match source {
        Source::Rev(r) => capture(root, "git", &["ls-tree", "-r", "--name-only", r])?,
        Source::Index => capture(root, "git", &["ls-files", "--cached"])?,
    };
    let mut names = BTreeMap::new();
    for file in files.lines().filter(|f| f.ends_with(".rs")) {
        let spec = match source {
            Source::Rev(r) => format!("{r}:{file}"),
            Source::Index => format!(":{file}"),
        };
        for (name, silenced) in tests_in(&capture(root, "git", &["show", &spec])?) {
            let e = names.entry(name).or_insert((0, 0));
            e.0 += 1;
            e.1 += usize::from(!silenced);
        }
    }
    Ok(names)
}

/// Names of the test functions in `src`.
#[cfg(test)]
pub fn test_names(src: &str) -> Vec<String> {
    tests_in(src).into_iter().map(|(n, _)| n).collect()
}

/// Test functions in `src`, each with whether it is silenced: `#[ignore]`d or
/// behind a `#[cfg(...)]` attribute, either of which stops it running in tier 1.
pub fn tests_in(src: &str) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let mut pending = false;
    let mut silenced = false;
    for line in src.lines().map(str::trim) {
        if TEST_ATTRS.iter().any(|a| line.starts_with(a)) {
            pending = true;
        }
        if line.starts_with("#[ignore") || line.starts_with("#[cfg(") {
            silenced = true;
        }
        if !pending {
            if !line.starts_with("#[") && !line.starts_with("///") {
                silenced = false;
            }
            continue;
        }
        if let Some(at) = line.find("fn ") {
            let name: String = line[at + 3..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                .collect();
            out.push((name, silenced));
            pending = false;
            silenced = false;
        }
    }
    out
}

fn declared(messages: &str, trailer: &str) -> Vec<String> {
    messages
        .lines()
        .filter_map(|l| l.trim().strip_prefix(trailer))
        .flat_map(|rest| rest.split([',', ' ']))
        .map(|n| n.trim().to_owned())
        .filter(|n| !n.is_empty())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proc::testutil::write;

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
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

    fn repo_with_one_test() -> (tempfile::TempDir, String) {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        git(d, &["init", "-q", "-b", "main"]);
        git(d, &["config", "commit.gpgsign", "false"]);
        write(
            d,
            "crates/a/src/lib.rs",
            "#[cfg(test)]\nmod tests {\n    #[test]\n    fn keeps_the_cap() {}\n}\n",
        );
        git(d, &["add", "-A"]);
        git(d, &["commit", "-q", "-m", "P00.1: add a test"]);
        let base = git(d, &["rev-parse", "HEAD"]).trim().to_owned();
        (dir, base)
    }

    /// P00-AC7: a commit removing a `#[test]` without a `Removes-test:` line
    /// fails `xtask tests-kept` against the base.
    #[test]
    fn p00_ac7_removing_a_test_without_the_trailer_fails() {
        let (dir, base) = repo_with_one_test();
        let d = dir.path();
        write(d, "crates/a/src/lib.rs", "pub fn nothing() {}\n");
        git(d, &["commit", "-q", "-am", "P00.2: drop it"]);
        let err = check(d, &base, &Head::Rev("HEAD".into()), None).unwrap_err();
        assert!(err.contains("keeps_the_cap"), "{err}");
    }

    #[test]
    fn the_trailer_in_history_or_in_the_pending_message_accepts_a_removal() {
        let (dir, base) = repo_with_one_test();
        let d = dir.path();
        write(d, "crates/a/src/lib.rs", "pub fn nothing() {}\n");
        git(d, &["add", "-A"]);
        let msg = "P00.2: drop it\n\nRemoves-test: keeps_the_cap\n";
        assert!(check(d, &base, &Head::Index, None).is_err());
        assert!(check(d, &base, &Head::Index, Some(msg)).is_ok());
        git(d, &["commit", "-q", "-m", msg]);
        assert!(check(d, &base, &Head::Rev("HEAD".into()), None).is_ok());
    }

    #[test]
    fn ignoring_an_existing_test_needs_its_own_trailer() {
        let (dir, base) = repo_with_one_test();
        let d = dir.path();
        write(
            d,
            "crates/a/src/lib.rs",
            "#[cfg(test)]\nmod tests {\n    #[test]\n    #[ignore]\n    fn keeps_the_cap() {}\n    #[test]\n    #[ignore]\n    fn new_docker_test() {}\n}\n",
        );
        git(d, &["add", "-A"]);
        let err = check(d, &base, &Head::Index, None).unwrap_err();
        assert!(err.contains("keeps_the_cap (now ignored"), "{err}");
        assert!(!err.contains("new_docker_test"), "{err}");
        assert!(
            check(
                d,
                &base,
                &Head::Index,
                Some("x\n\nIgnores-test: keeps_the_cap\n")
            )
            .is_ok()
        );
    }

    #[test]
    fn moving_a_test_to_another_file_is_not_a_removal() {
        let (dir, base) = repo_with_one_test();
        let d = dir.path();
        write(d, "crates/a/src/lib.rs", "mod moved;\n");
        write(
            d,
            "crates/a/src/moved.rs",
            "#[tokio::test]\nasync fn keeps_the_cap() {}\n",
        );
        git(d, &["add", "-A"]);
        git(d, &["commit", "-q", "-m", "P00.2: move it"]);
        assert!(check(d, &base, &Head::Rev("HEAD".into()), None).is_ok());
        assert_eq!(default_base(d), None);
        assert_eq!(merge_base(d), None);
    }

    #[test]
    fn test_names_follow_attributes_across_other_attributes() {
        let src =
            "#[test]\n#[should_panic]\nfn a() {}\nfn helper() {}\n#[rstest]\nfn b(x: u8) {}\n";
        assert_eq!(test_names(src), vec!["a", "b"]);
        assert_eq!(declared("x\nRemoves-test: a, b\n", TRAILER), vec!["a", "b"]);
        let src = "#[test]\n#[ignore = \"docker\"]\nfn a() {}\n#[cfg(any())]\n#[test]\nfn b() {}\n#[test]\nfn c() {}\n";
        let silenced: Vec<bool> = tests_in(src).into_iter().map(|(_, s)| s).collect();
        assert_eq!(silenced, vec![true, true, false]);
    }
}
