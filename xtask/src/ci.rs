//! The cargo steps: fmt, clippy, test, doc, and `check-crate` for one crate.

use std::path::Path;

use crate::proc::{Outcome, run};

/// `cargo fmt --check` over the workspace, or one package.
pub fn fmt(root: &Path, package: Option<&str>) -> Outcome {
    match package {
        Some(p) => run(root, "cargo", &["fmt", "-p", p, "--", "--check"], &[]),
        None => run(root, "cargo", &["fmt", "--all", "--", "--check"], &[]),
    }
}

/// Clippy over every target with warnings denied.
pub fn clippy(root: &Path, package: Option<&str>) -> Outcome {
    let scope = package.map_or(vec!["--workspace"], |p| vec!["-p", p]);
    let mut args = vec!["clippy"];
    args.extend(scope);
    args.extend(["--all-targets", "--", "-D", "warnings"]);
    run(root, "cargo", &args, &[])
}

/// Every test, including doc tests.
pub fn test(root: &Path, package: Option<&str>) -> Outcome {
    let scope = package.map_or(vec!["--workspace"], |p| vec!["-p", p]);
    let mut args = vec!["test"];
    args.extend(scope);
    run(root, "cargo", &args, &[])
}

/// Rustdoc with warnings denied, so broken intra-doc links fail.
pub fn doc(root: &Path) -> Outcome {
    run(
        root,
        "cargo",
        &["doc", "--workspace", "--no-deps"],
        &[("RUSTDOCFLAGS", "-D warnings")],
    )
}

/// The fast loop for one crate: fmt, clippy and tests. Agent hooks call this
/// after every edit to a `.rs` file.
pub fn check_crate(root: &Path, package: &str) -> Outcome {
    fmt(root, Some(package))?;
    clippy(root, Some(package))?;
    test(root, Some(package))
}
