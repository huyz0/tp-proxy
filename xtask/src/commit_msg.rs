//! `xtask commit-msg <file>`: the commit-msg hook. The subject has the form of
//! a plan task id (`P07.3: lowercase summary`; the id itself is not looked up) or is a `Merge`/`Revert`, and the message
//! carries a `Co-Authored-By:` trailer.

/// Check one commit message. Lines starting with `#` are git's comments.
pub fn check(message: &str) -> Result<(), String> {
    let lines: Vec<&str> = message.lines().filter(|l| !l.starts_with('#')).collect();
    let subject = lines.first().copied().unwrap_or_default();
    if subject.starts_with("Merge ") || subject.starts_with("Revert ") {
        return Ok(());
    }
    if !task_subject(subject) {
        return Err(format!(
            "commit-msg: the subject must be `PNN.N: lowercase summary` naming a plan task, \
             or start with `Merge ` or `Revert `\n  got: {subject}"
        ));
    }
    if !lines.iter().any(|l| l.starts_with("Co-Authored-By: ")) {
        return Err("commit-msg: missing a `Co-Authored-By:` trailer".into());
    }
    Ok(())
}

/// `^P[0-9]{2}\.[0-9]+: [a-z]`.
fn task_subject(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() < 7
        || b[0] != b'P'
        || !b[1].is_ascii_digit()
        || !b[2].is_ascii_digit()
        || b[3] != b'.'
    {
        return false;
    }
    let digits = b[4..].iter().take_while(|c| c.is_ascii_digit()).count();
    let rest = &b[4 + digits..];
    digits > 0
        && rest.len() >= 3
        && rest[0] == b':'
        && rest[1] == b' '
        && rest[2].is_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRAILER: &str = "\n\nCo-Authored-By: A <a@example.com>\n";

    /// P00-AC8: the commit-msg hook (`.githooks/commit-msg`, which calls this)
    /// rejects the subject `fix stuff`.
    #[test]
    fn p00_ac8_commit_msg_hook_rejects_fix_stuff() {
        let err = check(&format!("fix stuff{TRAILER}")).unwrap_err();
        assert!(err.contains("got: fix stuff"), "{err}");
        let hook =
            std::fs::read_to_string(crate::proc::workspace_root().join(".githooks/commit-msg"))
                .unwrap();
        assert!(
            hook.contains("cargo xtask commit-msg"),
            "the hook must call this check"
        );
    }

    /// P00-AC1: on a fresh clone, `scripts/setup-hooks.sh` points git at the
    /// tracked hooks and the pre-commit hook runs `cargo xtask ci`. The `ci`
    /// job in `.github/workflows/ci.yml` runs exactly that sequence on a fresh
    /// clone for every push, which is the "then it passes" half.
    #[test]
    fn p00_ac1_setup_hooks_on_a_fresh_clone_installs_the_ci_hook() {
        let root = crate::proc::workspace_root();
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(d)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8(out.stdout).unwrap()
        };
        git(&["init", "-q"]);
        for f in [
            "scripts/setup-hooks.sh",
            ".githooks/pre-commit",
            ".githooks/commit-msg",
        ] {
            crate::proc::testutil::write(d, f, &std::fs::read_to_string(root.join(f)).unwrap());
        }
        let out = std::process::Command::new("sh")
            .arg("scripts/setup-hooks.sh")
            .current_dir(d)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(git(&["config", "core.hooksPath"]).trim(), ".githooks");
        let pre = std::fs::read_to_string(d.join(".githooks/pre-commit")).unwrap();
        assert!(pre.contains("cargo xtask ci"));
        let ci = std::fs::read_to_string(root.join(".github/workflows/ci.yml")).unwrap();
        let setup = ci.find("run: scripts/setup-hooks.sh").unwrap();
        assert!(
            ci[setup..].contains("run: cargo xtask ci"),
            "CI must run ci after the hook setup"
        );
    }

    #[test]
    fn task_subjects_with_a_trailer_pass() {
        assert!(check(&format!("P07.3: rewrite the path{TRAILER}")).is_ok());
        assert!(check(&format!("P12.10: x{TRAILER}# a git comment\n")).is_ok());
        assert!(check("Merge branch 'main'\n").is_ok());
        assert!(check("Revert \"P01.1: x\"\n").is_ok());
    }

    #[test]
    fn malformed_subjects_and_missing_trailers_fail() {
        for bad in [
            "P7.3: x",
            "P07: x",
            "P07.3 x",
            "P07.3: Capital",
            "P07.: x",
            "p07.3: x",
            "",
        ] {
            assert!(check(&format!("{bad}{TRAILER}")).is_err(), "{bad:?} passed");
        }
        assert!(
            check("P07.3: fine subject\n")
                .unwrap_err()
                .contains("Co-Authored-By")
        );
    }
}
