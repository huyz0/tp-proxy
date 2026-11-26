//! The single task runner. Git hooks, CI and agent hooks all call these
//! commands, so no check is implemented twice. Run `cargo xtask help`.

mod agent_hook;
mod arch;
mod bench;
mod budgets;
mod ci;
mod commit_msg;
mod coverage;
mod crypto;
mod e2e;
mod envoy_pin;
mod fuzz;
mod gates;
mod images;
mod metadata;
mod mutants;
mod perf;
mod proc;
mod release;
mod sansio;
mod secrets;
mod smoke;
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
  envoy-pin           every file that names the Envoy release names the same one
  sans-io             pure crates name no socket and read no real clock
  secrets             no expose() result reaches a formatting macro
  tests-kept [--base <rev>] [--staged <message-file>]
                      no test disappears without a `Removes-test:` line
  trace               every acceptance id in docs/specs has a test
  commit-msg <file>   the commit-msg hook: subject, trailer, tests-kept
  agent-hook <pre-edit|post-edit>
                      agent edit hooks; read the hook JSON on stdin
  bench               instruction counts for the hot-path cases, recorded
  images <module|extproc|probe|minifugu|mock-tpuf|...>
                      build a Docker image (see xtask/src/images.rs)
  e2e [tier] [--no-build] [--backend module|extproc] [--prove]
                      the Docker tiers (mocks, read, write, ...); fails
                      without Docker; --prove runs only prove_* tests
  fuzz [target] [--seconds N]
                      the cargo-fuzz targets in fuzz/, 60 s each by default
  mutants [crate]     cargo-mutants over the pure crates; fails on a
                      survivor not triaged in docs/product/mutants.md
  release --dry-run | --version <v>
                      host-arch release artifacts, SHA256SUMS, and the
                      module loaded in stock Envoy v1.37.0 (target/dist)
  smoke --real        the manual suite against a real turbopuffer
                      (TPUF_API_KEY, TPUF_REGION); not gated
  perf                judge the scale tier's records (sweep, storm, soaks)
                      in target/perf against the budgets
  skills | adrs       skill frontmatter and ADR structure
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let root = workspace_root();
    if let ["agent-hook", kind] = args.as_slice() {
        // Claude Code reads exit code 2 as "blocked, tell the agent why".
        let mut payload = String::new();
        let _ = std::io::Read::read_to_string(&mut std::io::stdin(), &mut payload);
        return match agent_hook_run(&root, kind, &payload) {
            Ok(()) => ExitCode::SUCCESS,
            Err(msg) => {
                eprintln!("xtask: {msg}");
                ExitCode::from(2)
            }
        };
    }
    match dispatch(&root, &args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("xtask: {msg}");
            ExitCode::FAILURE
        }
    }
}

fn agent_hook_run(root: &Path, kind: &str, payload: &str) -> Outcome {
    match kind {
        "pre-edit" => agent_hook::pre_edit(payload),
        "post-edit" => agent_hook::post_edit(root, payload, &|k| ci::check_crate(root, k)),
        other => Err(format!("unknown agent hook `{other}`")),
    }
}

fn dispatch(root: &Path, args: &[&str]) -> Outcome {
    match args {
        [] | ["ci"] => run_ci(root),
        ["help" | "--help" | "-h"] => {
            print!("{USAGE}");
            Ok(())
        }
        ["gate", phase] => gates::run(
            root,
            phase,
            &run_ci,
            &|r, c| coverage::check(r, Some(c)),
            // A gate's tier may carry flags: `read --backend extproc`.
            &|r, t| e2e_run(r, &t.split_whitespace().collect::<Vec<_>>()),
        ),
        ["check-crate", krate] => ci::check_crate(root, krate),
        ["coverage"] => coverage::check(root, None),
        ["coverage", krate] => coverage::check(root, Some(krate)),
        ["fmt"] => ci::fmt(root, None),
        ["clippy"] => ci::clippy(root, None),
        ["test"] => ci::test(root, None),
        ["doc"] => ci::doc(root),
        ["bench"] => bench::run(root),
        ["budgets"] => budgets::check(root),
        ["arch"] => arch::check(root),
        ["crypto-free"] => crypto::check(root),
        ["envoy-pin"] => envoy_pin::check(root),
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
        ["images", name] => images::build(root, name),
        ["fuzz", rest @ ..] => fuzz::run(root, &fuzz::parse(rest)?),
        ["mutants"] => mutants::run(root, None),
        ["mutants", krate] => mutants::run(root, Some(krate)),
        ["e2e", rest @ ..] => e2e_run(root, rest),
        ["release", rest @ ..] => release::run(root, rest),
        ["perf"] => perf_judge(root),
        ["smoke", rest @ ..] => smoke::run(root, rest),
        ["commit-msg", file] => {
            commit_msg::check(&proc::read(Path::new(file))?)?;
            tests_kept_staged(root, file)
        }
        _ => Err(format!("unknown command `{}`\n{USAGE}", args.join(" "))),
    }
}

/// `xtask perf`: the P12 gate's judges over the records the scale tier
/// left, so the nightly run fails on a regression rather than only
/// uploading the numbers.
fn perf_judge(root: &Path) -> Outcome {
    use budgets::{
        CACHE_HIT_ADDED_P99_US, COLD_STORM_RESOLVER_CALLS, SOAK_MEMORY_GROWTH_PCT, SOAK_SECONDS,
        TAIL_AMPLIFICATION_MAX,
    };
    perf::sweep(root, CACHE_HIT_ADDED_P99_US, TAIL_AMPLIFICATION_MAX)?;
    perf::cold_storm(root, COLD_STORM_RESOLVER_CALLS)?;
    perf::soak(root, SOAK_SECONDS, SOAK_MEMORY_GROWTH_PCT)
}

/// `xtask e2e` with the real Docker, image builds and cargo.
fn e2e_run(root: &Path, args: &[&str]) -> Outcome {
    let env = e2e::Env {
        docker: &|| e2e::docker_available(root),
        image: &|name| images::build(root, name),
        cargo: &|args, envs| proc::run(root, "cargo", args, envs),
        list: &|args, _| proc::capture(root, "cargo", args),
    };
    e2e::run(args, &env)
}

/// Every per-commit check. The order puts the fast static checks first.
fn run_ci(root: &Path) -> Outcome {
    ci::fmt(root, None)?;
    budgets::check(root)?;
    sansio::check(root)?;
    arch::check(root)?;
    crypto::check(root)?;
    envoy_pin::check(root)?;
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
    fn perf_fails_without_records_and_hooks_are_checked() {
        let dir = tempfile::tempdir().unwrap();
        assert!(dispatch(dir.path(), &["perf"]).is_err());
        assert!(agent_hook_run(Path::new("."), "nope", "").is_err());
        assert!(agent_hook_run(Path::new("."), "pre-edit", "{}").is_ok());
    }

    #[test]
    fn help_succeeds() {
        assert!(dispatch(Path::new("."), &["help"]).is_ok());
    }
}
