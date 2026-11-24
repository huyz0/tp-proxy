//! The single task runner. Git hooks, CI and agent hooks all call these
//! commands, so no check is implemented twice. Run `cargo xtask help`.

mod arch;
mod budgets;
mod ci;
mod coverage;
mod crypto;
mod gates;
mod metadata;
mod proc;
mod sansio;
mod secrets;
mod tests_kept;
mod trace;

use std::path::Path;
use std::process::ExitCode;

use proc::{Outcome, workspace_root};

const USAGE: &str = "\
usage: cargo xtask <command>

  ci                  every per-commit check, in order
  gate <phase>        the phase's completion gate, e.g. `gate P00`
  check-crate <name>  fmt, clippy and tests for one crate
  fmt | clippy | test | doc
  coverage [crate]    per-crate line coverage against the floors
  budgets             source file size budget, and every threshold
  arch                crate dependencies point downward only
  crypto-free         shipped crates link no TLS, crypto or KMS crate
  sans-io             pure crates name no socket and read no real clock
  secrets             no expose() result reaches a formatting macro
  tests-kept [--base <rev>] [--staged <message-file>]
                      no test disappears without a `Removes-test:` line
  trace               every acceptance id in docs/specs has a test
  skills | adrs       skill frontmatter and ADR structure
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
        ["gate", phase] => gates::run(root, phase, &run_ci, &|r, c| coverage::check(r, Some(c))),
        ["check-crate", krate] => ci::check_crate(root, krate),
        ["coverage"] => coverage::check(root, None),
        ["coverage", krate] => coverage::check(root, Some(krate)),
        ["fmt"] => ci::fmt(root, None),
        ["clippy"] => ci::clippy(root, None),
        ["test"] => ci::test(root, None),
        ["doc"] => ci::doc(root),
        ["budgets"] => budgets::check(root),
        ["arch"] => arch::check(root),
        ["crypto-free"] => crypto::check(root),
        ["sans-io"] => sansio::check(root),
        ["secrets"] => secrets::check(root),
        ["trace"] => trace::check(root),
        ["skills"] => gates::skills(root, &[]),
        ["adrs"] => gates::adrs(root, 0),
        ["tests-kept"] => tests_kept_default(root),
        ["tests-kept", "--staged", message] => tests_kept_staged(root, message),
        ["tests-kept", "--base", base] => {
            tests_kept::check(root, base, &tests_kept::Head::Rev("HEAD".into()), None)
        }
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
    secrets::check(root)?;
    tests_kept_default(root)?;
    trace::check(root)?;
    gates::skills(root, &[])?;
    gates::adrs(root, 0)?;
    ci::clippy(root, None)?;
    ci::test(root, None)?;
    ci::doc(root)?;
    println!("\nxtask: ci passed");
    Ok(())
}

/// `tests-kept` against where this branch left `origin/main`.
fn tests_kept_default(root: &Path) -> Outcome {
    match tests_kept::default_base(root) {
        Some(base) => tests_kept::check(root, &base, &tests_kept::Head::Rev("HEAD".into()), None),
        None => {
            println!("tests-kept: no commits ahead of origin/main, nothing to compare");
            Ok(())
        }
    }
}

/// `tests-kept` for the commit being made: the index against the base, with
/// the pending message's `Removes-test:` lines.
fn tests_kept_staged(root: &Path, message_file: &str) -> Outcome {
    let message = proc::read(Path::new(message_file))?;
    match tests_kept::merge_base(root) {
        Some(base) => tests_kept::check(root, &base, &tests_kept::Head::Index, Some(&message)),
        None => Ok(()),
    }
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
