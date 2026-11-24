//! `xtask gate <phase>`: the table of what "phase done" means, one row per
//! phase. A phase adds its own row in its pull request; a phase without a row
//! has no gate yet and fails, so nobody can claim one passed.

use std::path::Path;

use crate::proc::{Outcome, read, rel, walk};
use crate::trace;

/// One check in a phase gate.
#[derive(Debug, Clone, Copy)]
pub enum Check {
    /// `cargo xtask ci`.
    Ci,
    /// The phase has a spec under `docs/specs/` with at least one acceptance
    /// id, and every id is traced to a test.
    Traced,
    /// `cargo xtask coverage <crate>` for each crate.
    Coverage(&'static [&'static str]),
    /// At least this many ADRs, numbered from 0001 with no gap, each complete.
    Adrs(usize),
    /// These skills exist and every skill has valid frontmatter.
    Skills(&'static [&'static str]),
    /// `cargo xtask bench` has recorded a count for each of these cases.
    Benches(&'static [&'static str]),
    /// `cargo xtask bench`'s record holds each case at or under its budget.
    BenchBudgets(&'static [(&'static str, Option<u64>)]),
    /// `cargo xtask fuzz` runs every target this many seconds with no finding.
    Fuzz(u64),
    /// These ADRs (by number) are `Status: Accepted` and each records a
    /// `Measured result`, for phases that decide by experiment (P01).
    Measured(&'static [&'static str]),
    /// `cargo xtask e2e <tier>` for each tier: the Docker tiers, which fail
    /// without Docker rather than pass vacuously.
    E2e(&'static [&'static str]),
    /// This proto file carries the frozen-contract header (ADR 0020).
    FrozenProto(&'static str),
    /// `cargo test -p <crate> --features integration` for each crate: tests
    /// that bind real sockets and read the wall clock, kept out of tier 1.
    Integration(&'static [&'static str]),
    /// The three-leg record the `perf` tier writes holds the module's added
    /// p50 and p99 over Envoy alone within these microseconds.
    ThreeLeg {
        /// Added p50 budget.
        p50_us: u64,
        /// Added p99 budget.
        p99_us: u64,
    },
    /// Both backends' three-leg records exist, and what each adds to a cache
    /// hit over Envoy alone is printed side by side (P11). Recorded, not
    /// budgeted: the module's budget is `ThreeLeg`.
    BackendComparison,
    /// The record the `write` tier writes holds a 1 MiB CMEK write's added
    /// p50 over the same write without CMEK within these microseconds.
    CmekWrite {
        /// Added p50 budget.
        p50_us: u64,
    },
    /// The `scale` tier's sweep record holds the module's added p99 and
    /// tail amplification within these at every level (P12-AC1).
    Sweep {
        /// Added p99 budget.
        p99_us: u64,
        /// p99 / p50 budget.
        tail: f64,
    },
    /// Both backends' soak records ran at least `seconds`, saw no fault
    /// apart from the outage, and grew under `growth_pct` (P12-AC2, AC3).
    Soak {
        /// The shortest soak that counts.
        seconds: u64,
        /// Memory growth budget, percent.
        growth_pct: f64,
    },
    /// The cold-start storm called the resolver exactly this many times.
    ColdStorm(u64),
    /// The record the `capture` tier writes holds a write's added p50 with
    /// capture on over capture off within these microseconds.
    CaptureWrite {
        /// Added p50 budget.
        p50_us: u64,
    },
}

#[path = "gate_table.rs"]
mod table;
pub use table::GATES;

/// Run the gate for `phase`.
pub fn run(
    root: &Path,
    phase: &str,
    ci: &dyn Fn(&Path) -> Outcome,
    cov: &dyn Fn(&Path, &str) -> Outcome,
    e2e: &dyn Fn(&Path, &str) -> Outcome,
) -> Outcome {
    let Some((_, checks)) = GATES.iter().find(|(p, _)| *p == phase) else {
        return Err(format!(
            "gate {phase} is not defined: {phase} adds its row to GATES in xtask/src/gate_table.rs"
        ));
    };
    for check in *checks {
        match check {
            Check::Ci => ci(root)?,
            Check::Coverage(crates) => {
                for c in *crates {
                    cov(root, c)?;
                }
            }
            Check::Traced => traced(root, phase)?,
            Check::Adrs(n) => adrs(root, *n)?,
            Check::Skills(required) => skills(root, required)?,
            Check::Benches(cases) => crate::bench::recorded(root, cases)?,
            Check::BenchBudgets(budgets) => crate::bench::within(root, budgets)?,
            Check::Fuzz(seconds) => crate::fuzz::run(
                root,
                &crate::fuzz::Request {
                    target: None,
                    seconds: *seconds,
                },
            )?,
            Check::Measured(numbers) => measured(root, numbers)?,
            Check::E2e(tiers) => {
                for t in *tiers {
                    e2e(root, t)?;
                }
            }
            Check::FrozenProto(path) => frozen_proto(root, path)?,
            Check::ThreeLeg { p50_us, p99_us } => crate::bench::three_leg(root, *p50_us, *p99_us)?,
            Check::CmekWrite { p50_us } => crate::bench::cmek_write(root, *p50_us)?,
            Check::BackendComparison => backend_comparison(root)?,
            Check::CaptureWrite { p50_us } => crate::bench::capture_write(root, *p50_us)?,
            Check::Sweep { p99_us, tail } => crate::perf::sweep(root, *p99_us, *tail)?,
            Check::Soak {
                seconds,
                growth_pct,
            } => crate::perf::soak(root, *seconds, *growth_pct)?,
            Check::ColdStorm(calls) => crate::perf::cold_storm(root, *calls)?,
            Check::Integration(crates) => {
                for c in *crates {
                    crate::proc::run(
                        root,
                        "cargo",
                        &["test", "-p", c, "--features", "integration"],
                        &[],
                    )?;
                }
            }
        }
    }
    println!("\nxtask: gate {phase} passed");
    Ok(())
}

/// What each backend adds to a hit's p50 and p99 over Envoy alone, from
/// the two three-leg records.
pub fn backend_comparison(root: &Path) -> Outcome {
    use crate::bench::{THREE_LEG, THREE_LEG_EXTPROC, legs};
    for (file, leg) in [(THREE_LEG, "module"), (THREE_LEG_EXTPROC, "extproc")] {
        let get = legs(root, file)?;
        let p50 = get(leg, "p50_us")?.saturating_sub(get("envoy", "p50_us")?);
        let p99 = get(leg, "p99_us")?.saturating_sub(get("envoy", "p99_us")?);
        println!("backends: {leg} adds p50 {p50} us, p99 {p99} us to a cache hit");
    }
    Ok(())
}

fn traced(root: &Path, phase: &str) -> Outcome {
    let ids = trace::spec_ids(root)?;
    let prefix = format!("{phase}-AC");
    if !ids.keys().any(|id| id.starts_with(&prefix)) {
        return Err(format!(
            "gate {phase}: no spec under docs/specs/ lists a {prefix}N id"
        ));
    }
    trace::check(root)
}

/// The lines a frozen proto's header must hold (ADR 0020).
pub const FROZEN_HEADER: &[&str] = &[
    "// FROZEN: ",
    "field number is never reused",
    "zero value of every field is the safe default",
    "is a new package",
];

/// `path` exists and opens with the frozen header before `syntax`.
pub fn frozen_proto(root: &Path, path: &str) -> Outcome {
    let text = read(&root.join(path))?;
    let header = text.split("syntax =").next().unwrap_or_default();
    let missing: Vec<&str> = FROZEN_HEADER
        .iter()
        .copied()
        .filter(|l| !header.contains(l))
        .collect();
    if missing.is_empty() {
        println!("frozen-proto: {path} carries the frozen header");
        Ok(())
    } else {
        Err(format!(
            "frozen-proto: {path} lacks, before `syntax =`: {}",
            missing.join("; ")
        ))
    }
}

/// Every ADR file in `docs/decisions`, sorted.
fn adr_files(root: &Path) -> Vec<std::path::PathBuf> {
    let mut files = Vec::new();
    walk(&root.join("docs/decisions"), &mut files, &|p| {
        p.file_name().and_then(|n| n.to_str()).is_some_and(|n| {
            n.len() > 5 && n[..4].bytes().all(|b| b.is_ascii_digit()) && n.ends_with(".md")
        })
    });
    files.sort();
    files
}

/// Each ADR is numbered in sequence and has a status and the four sections.
pub fn adrs(root: &Path, at_least: usize) -> Outcome {
    const SECTIONS: &[&str] = &[
        "## Context",
        "## Decision",
        "## Consequences",
        "## Alternatives rejected",
    ];
    let files = adr_files(root);
    let mut errors = Vec::new();
    for (i, f) in files.iter().enumerate() {
        let name = rel(root, f);
        let want = format!("{:04}-", i + 1);
        if !f
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with(&want))
        {
            errors.push(format!(
                "  {name}: expected number {want} (no gaps, no reuse)"
            ));
        }
        let text = read(f)?;
        if !text.lines().any(|l| l.starts_with("Status: ")) {
            errors.push(format!("  {name}: no `Status:` line"));
        }
        for s in SECTIONS.iter().filter(|s| !text.contains(**s)) {
            errors.push(format!("  {name}: missing `{s}`"));
        }
    }
    if files.len() < at_least {
        errors.push(format!(
            "  {} ADRs, expected at least {at_least}",
            files.len()
        ));
    }
    if errors.is_empty() {
        println!("adrs: {} records, numbered and complete", files.len());
        Ok(())
    } else {
        Err(format!("adrs:\n{}", errors.join("\n")))
    }
}

/// Each numbered ADR exists, is accepted, and names its measured result.
pub fn measured(root: &Path, numbers: &[&str]) -> Outcome {
    let files = adr_files(root);
    let mut errors = Vec::new();
    for n in numbers {
        let prefix = format!("{n}-");
        let Some(f) = files.iter().find(|f| {
            f.file_name()
                .and_then(|x| x.to_str())
                .is_some_and(|x| x.starts_with(&prefix))
        }) else {
            errors.push(format!("  ADR {n} is missing"));
            continue;
        };
        let text = read(f)?;
        if !text.lines().any(|l| l.trim() == "Status: Accepted") {
            errors.push(format!("  {}: not `Status: Accepted`", rel(root, f)));
        }
        if !text.contains("Measured result") {
            errors.push(format!("  {}: names no `Measured result`", rel(root, f)));
        }
    }
    if errors.is_empty() {
        println!(
            "measured: ADRs {} accepted with results",
            numbers.join(", ")
        );
        Ok(())
    } else {
        Err(format!("measured:\n{}", errors.join("\n")))
    }
}

/// The Agent Skills frontmatter rules: `name` equals the directory and is
/// lowercase words joined by hyphens, at most 64 characters; `description` is
/// present, at most 1024 characters, with no angle brackets.
pub fn skills(root: &Path, required: &[&str]) -> Outcome {
    let dir = root.join(".agents/skills");
    let mut errors = Vec::new();
    for r in required {
        if !dir.join(r).join("SKILL.md").is_file() {
            errors.push(format!("  .agents/skills/{r}/SKILL.md is missing"));
        }
    }
    let mut files = Vec::new();
    walk(&dir, &mut files, &|p| {
        p.file_name().is_some_and(|n| n == "SKILL.md")
    });
    files.sort();
    for f in &files {
        let dirname = f
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        if let Err(e) = frontmatter(&read(f)?, dirname) {
            errors.push(format!("  {}: {e}", rel(root, f)));
        }
    }
    if errors.is_empty() {
        println!("skills: {} skills with valid frontmatter", files.len());
        Ok(())
    } else {
        Err(format!("skills:\n{}", errors.join("\n")))
    }
}

fn frontmatter(text: &str, dirname: &str) -> Result<(), String> {
    let body = text
        .strip_prefix("---\n")
        .ok_or("must start with a `---` line")?;
    let end = body
        .find("\n---")
        .ok_or("frontmatter is not closed by `---`")?;
    let field = |key: &str| {
        body[..end]
            .lines()
            .find_map(|l| l.strip_prefix(key).map(|v| v.trim().to_owned()))
    };
    let name = field("name:").ok_or("no `name:`")?;
    let valid = !name.is_empty()
        && name.len() <= 64
        && name.split('-').all(|w| {
            !w.is_empty()
                && w.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        });
    if !valid {
        return Err(format!(
            "`name: {name}` must be lowercase words joined by hyphens, at most 64 characters"
        ));
    }
    if name != dirname {
        return Err(format!(
            "`name: {name}` must equal its directory `{dirname}`"
        ));
    }
    let desc = field("description:").ok_or("no `description:`")?;
    if desc.is_empty() || desc.len() > 1024 || desc.contains(['<', '>']) {
        return Err("`description:` must be 1 to 1024 characters with no angle brackets".into());
    }
    Ok(())
}

#[cfg(test)]
#[path = "gates_tests.rs"]
mod tests;
