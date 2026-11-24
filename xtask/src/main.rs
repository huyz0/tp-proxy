//! The single task runner. Git hooks, CI and agent hooks all call these
//! commands, so no check is implemented twice. Run `cargo xtask help`.

mod arch;
mod budgets;
mod ci;
mod crypto;
mod metadata;
mod proc;
mod sansio;

use std::path::Path;
use std::process::ExitCode;

use proc::{Outcome, workspace_root};

const USAGE: &str = "\
usage: cargo xtask <command>

  ci                  every per-commit check, in order
  check-crate <name>  fmt, clippy and tests for one crate
  fmt | clippy | test | doc
  budgets             source file size budget, and every threshold
  arch                crate dependencies point downward only
  crypto-free         shipped crates link no TLS, crypto or KMS crate
  sans-io             pure crates name no socket and read no real clock
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match dispatch(&workspace_root(), &args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("xtask: {msg}");
            ExitCode::FAILURE
        }
    }
}

fn dispatch(root: &Path, args: &[&str]) -> Outcome {
    match args {
        [] | ["ci"] => run_ci(root),
        ["help" | "--help" | "-h"] => {
            print!("{USAGE}");
            Ok(())
        }
        ["check-crate", krate] => ci::check_crate(root, krate),
        ["fmt"] => ci::fmt(root, None),
        ["clippy"] => ci::clippy(root, None),
        ["test"] => ci::test(root, None),
        ["doc"] => ci::doc(root),
        ["budgets"] => budgets::check(root),
        ["arch"] => arch::check(root),
        ["crypto-free"] => crypto::check(root),
        ["sans-io"] => sansio::check(root),
        _ => Err(format!("unknown command `{}`\n{USAGE}", args.join(" "))),
    }
}

/// Every per-commit check. The order puts the fast static checks first.
fn run_ci(root: &Path) -> Outcome {
    ci::fmt(root, None)?;
    budgets::check(root)?;
    sansio::check(root)?;
    arch::check(root)?;
    crypto::check(root)?;
    ci::clippy(root, None)?;
    ci::test(root, None)?;
    ci::doc(root)?;
    println!("\nxtask: ci passed");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_command_fails_with_usage() {
        let err = dispatch(Path::new("."), &["frobnicate"]).unwrap_err();
        assert!(err.contains("unknown command `frobnicate`"), "{err}");
        assert!(err.contains("usage:"), "{err}");
    }

    #[test]
    fn help_succeeds() {
        assert!(dispatch(Path::new("."), &["help"]).is_ok());
    }
}
