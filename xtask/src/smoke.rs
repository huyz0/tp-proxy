//! `xtask smoke --real` (P12.7): the manual suite against a real
//! turbopuffer, `crates/tpx-testkit/tests/smoke.rs`. Not in any gate: the
//! development setup has no turbopuffer account.

use std::path::Path;

use crate::proc::{Outcome, on_path, run as exec};

const USAGE: &str =
    "usage: TPUF_API_KEY=... [TPUF_REGION=aws-us-east-1|gcp-us-central1] cargo xtask smoke --real";

/// Why the suite cannot start, if it cannot: the flag, the key (never its
/// value) and the region are checked before anything is built.
///
/// # Errors
///
/// A missing `--real`, an empty key, or an unknown region.
pub fn check(args: &[&str], var: &dyn Fn(&str) -> Option<String>) -> Outcome {
    if args != ["--real"] {
        return Err(format!(
            "smoke: runs only against a real turbopuffer, with --real\n{USAGE}"
        ));
    }
    if var("TPUF_API_KEY").is_none_or(|k| k.trim().is_empty()) {
        return Err(format!(
            "smoke: TPUF_API_KEY is not set (use a throwaway organisation: the suite writes and deletes a namespace)\n{USAGE}"
        ));
    }
    match var("TPUF_REGION").as_deref() {
        None | Some("aws-us-east-1" | "gcp-us-central1") => Ok(()),
        Some(other) => Err(format!(
            "smoke: TPUF_REGION={other} has no guide config\n{USAGE}"
        )),
    }
}

/// `xtask smoke --real`.
pub fn run(root: &Path, args: &[&str]) -> Outcome {
    check(args, &|k| std::env::var(k).ok())?;
    if !on_path("docker") {
        return Err("smoke: needs `docker` on PATH".into());
    }
    crate::images::build(root, "module")?;
    crate::images::build(root, "mock-resolver")?;
    exec(
        root,
        "cargo",
        &[
            "test",
            "-p",
            "tpx-testkit",
            "--test",
            "smoke",
            "--",
            "--ignored",
            "--nocapture",
        ],
        &[],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_flag_the_key_and_the_region_are_checked_first() {
        let with = |pairs: &'static [(&'static str, &'static str)]| {
            move |k: &str| {
                pairs
                    .iter()
                    .find(|(n, _)| *n == k)
                    .map(|(_, v)| (*v).to_owned())
            }
        };
        let key = with(&[("TPUF_API_KEY", "tpuf_x")]);
        assert!(check(&[], &key).unwrap_err().contains("--real"));
        check(&["--real"], &key).unwrap();
        let e = check(&["--real"], &with(&[("TPUF_API_KEY", " ")])).unwrap_err();
        assert!(e.contains("TPUF_API_KEY is not set"), "{e}");
        let gcp = with(&[
            ("TPUF_API_KEY", "tpuf_x"),
            ("TPUF_REGION", "gcp-us-central1"),
        ]);
        check(&["--real"], &gcp).unwrap();
        let bad = with(&[("TPUF_API_KEY", "tpuf_secret"), ("TPUF_REGION", "mars")]);
        let e = check(&["--real"], &bad).unwrap_err();
        assert!(e.contains("mars") && !e.contains("tpuf_secret"), "{e}");
    }
}
