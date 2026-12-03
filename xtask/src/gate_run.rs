//! Running one gate check, each distinct check once per gate.

use std::collections::BTreeSet;
use std::path::Path;

use super::{Check, adrs, backend_comparison, frozen_proto, measured, skills, traced};
use crate::proc::Outcome;

/// The runners a gate is given, so tests can stand in for the slow ones.
pub(super) struct Runners<'a> {
    pub(super) ci: &'a dyn Fn(&Path) -> Outcome,
    pub(super) cov: &'a dyn Fn(&Path, &str) -> Outcome,
    pub(super) e2e: &'a dyn Fn(&Path, &str) -> Outcome,
}

/// Run `check` for `phase` unless an identical one already ran in this
/// gate: `Previous` repeats many checks, and `ci` or a tier once is enough.
pub(super) fn one(
    root: &Path,
    phase: &str,
    check: &Check,
    fns: &Runners<'_>,
    done: &mut BTreeSet<String>,
) -> Outcome {
    let mut first = |key: String| done.insert(key);
    match check {
        Check::Coverage(crates) => {
            for c in *crates {
                if first(format!("coverage {c}")) {
                    (fns.cov)(root, c)?;
                }
            }
            return Ok(());
        }
        Check::E2e(tiers) => {
            for t in *tiers {
                // A perf tier writes the record a later judge in the same
                // row reads, so it runs again rather than leave that judge
                // a record from much earlier in the gate (ADR 0024).
                let key = if t.starts_with("perf") {
                    format!("e2e {t} for {phase}")
                } else {
                    format!("e2e {t}")
                };
                if first(key) {
                    (fns.e2e)(root, t)?;
                }
            }
            return Ok(());
        }
        Check::Traced => {
            if !first(format!("traced {phase}")) {
                return Ok(());
            }
        }
        other => {
            if !first(format!("{other:?}")) {
                return Ok(());
            }
        }
    }
    check_once(root, phase, check, fns)
}

/// Run `check` for `phase`; [`one`] has expanded the lists already.
fn check_once(root: &Path, phase: &str, check: &Check, fns: &Runners<'_>) -> Outcome {
    match check {
        Check::Ci => (fns.ci)(root)?,
        Check::Coverage(_) | Check::E2e(_) | Check::Previous => {}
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
        Check::FrozenProto(path) => frozen_proto(root, path)?,
        Check::ThreeLeg { p50_us, p99_us } => crate::bench::three_leg(root, *p50_us, *p99_us)?,
        Check::CmekWrite { p50_us } => crate::bench::cmek_write(root, *p50_us)?,
        Check::CacheMiss { p50_us } => crate::bench::cache_miss(root, *p50_us)?,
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
        Check::Prove => (fns.e2e)(root, "--prove")?,
        Check::ReleaseDryRun => crate::release::run(root, &["--dry-run"])?,
    }
    Ok(())
}
