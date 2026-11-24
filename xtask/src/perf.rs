//! Judges for the records the `scale` tier writes (P12): the concurrency
//! sweep, the soak and the cold-start storm. The tier measures; these read
//! the records and hold them to the budgets in `budgets.rs`, so a record
//! from a short or partial run cannot pass.

use std::path::Path;

use serde_json::Value;

use crate::proc::{Outcome, read};

/// The module's sweep record.
pub const SWEEP: &str = "target/perf/sweep.json";
/// The ext_proc sweep, recorded and printed, not budgeted.
pub const SWEEP_EXTPROC: &str = "target/perf/sweep-extproc.json";
/// The soak records, one per backend.
pub const SOAKS: [&str; 2] = ["target/perf/soak.json", "target/perf/soak-extproc.json"];
/// The cold-start storm record.
pub const COLD_STORM: &str = "target/perf/cold-storm.json";
/// The levels the sweep must hold.
pub const LEVELS: [u64; 4] = [1, 8, 32, 128];

fn load(root: &Path, file: &str) -> Result<Value, String> {
    let path = root.join(file);
    if !path.is_file() {
        return Err(format!(
            "perf: {file} is missing; run `cargo xtask e2e scale` (and `--backend extproc`)"
        ));
    }
    serde_json::from_str(&read(&path)?).map_err(|e| format!("perf: {file} is not JSON: {e}"))
}

fn num(v: &Value, path: &[&str], file: &str) -> Result<u64, String> {
    let mut at = v;
    for p in path {
        at = &at[*p];
    }
    at.as_u64()
        .ok_or_else(|| format!("perf: {file} has no {}", path.join(".")))
}

/// One measurement: its added p99 over Envoy alone and its tail
/// amplification (p99 over p50).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Attempt {
    pub added_p99_us: u64,
    pub tail: f64,
}

/// Each level's attempts, as `(c, attempts)`.
///
/// # Errors
///
/// The record is missing, malformed, or lacks a level.
pub fn sweep_levels(root: &Path, file: &str) -> Result<Vec<(u64, Vec<Attempt>)>, String> {
    let doc = load(root, file)?;
    let leg = doc["leg"]
        .as_str()
        .ok_or_else(|| format!("perf: {file} has no leg"))?
        .to_owned();
    let levels = doc["levels"].as_array().cloned().unwrap_or_default();
    let mut out = Vec::new();
    for want in LEVELS {
        let l = levels
            .iter()
            .find(|l| l["c"].as_u64() == Some(want))
            .ok_or_else(|| format!("perf: {file} has no level c={want}"))?;
        let attempts = l["attempts"].as_array().cloned().unwrap_or_default();
        if attempts.is_empty() {
            return Err(format!("perf: {file} level c={want} has no attempts"));
        }
        let mut got = Vec::new();
        for a in &attempts {
            let envoy = num(a, &["envoy", "p99_us"], file)?;
            let p50 = num(a, &[&leg, "p50_us"], file)?.max(1);
            let p99 = num(a, &[&leg, "p99_us"], file)?;
            #[allow(clippy::cast_precision_loss)]
            let tail = p99 as f64 / p50 as f64;
            got.push(Attempt {
                added_p99_us: p99.saturating_sub(envoy),
                tail,
            });
        }
        out.push((want, got));
    }
    Ok(out)
}

fn show(a: &[Attempt]) -> String {
    a.iter()
        .map(|a| format!("{} us/{:.2}", a.added_p99_us, a.tail))
        .collect::<Vec<_>>()
        .join(", ")
}

/// P12-AC1: at every level one of the module's attempts adds under
/// `p99_us` to Envoy alone's p99 with tail amplification under `tail_max`
/// (ADR 0029). The ext_proc sweep is printed beside it when present.
pub fn sweep(root: &Path, p99_us: u64, tail_max: f64) -> Outcome {
    let mut bad = measured_enough(root, SWEEP)?;
    for (c, attempts) in sweep_levels(root, SWEEP)? {
        println!(
            "sweep: module c={c:<3} added p99/tail per attempt: {}",
            show(&attempts)
        );
        if !attempts
            .iter()
            .any(|a| a.added_p99_us < p99_us && a.tail < tail_max)
        {
            bad.push(format!(
                "c={c}: no attempt within added p99 {p99_us} us and tail {tail_max} ({})",
                show(&attempts)
            ));
        }
    }
    if let Ok(x) = sweep_levels(root, SWEEP_EXTPROC) {
        for (c, attempts) in x {
            println!(
                "sweep: extproc c={c:<3} added p99/tail per attempt: {} (recorded)",
                show(&attempts)
            );
        }
    }
    if bad.is_empty() {
        Ok(())
    } else {
        Err(format!("sweep: {}", bad.join("; ")))
    }
}

/// Levels of `file` with fewer than [`SWEEP_ATTEMPTS`](crate::budgets::SWEEP_ATTEMPTS) attempts, or an
/// attempt with fewer than [`SWEEP_MIN_SAMPLES`](crate::budgets::SWEEP_MIN_SAMPLES) requests on a leg: "best
/// of three" means three were measured.
fn measured_enough(root: &Path, file: &str) -> Result<Vec<String>, String> {
    use crate::budgets::{SWEEP_ATTEMPTS, SWEEP_MIN_SAMPLES};
    let doc = load(root, file)?;
    let leg = doc["leg"].as_str().unwrap_or("module").to_owned();
    let mut bad = Vec::new();
    for l in doc["levels"].as_array().cloned().unwrap_or_default() {
        let c = l["c"].as_u64().unwrap_or(0);
        let attempts = l["attempts"].as_array().cloned().unwrap_or_default();
        if !attempts.is_empty() && attempts.len() < SWEEP_ATTEMPTS {
            bad.push(format!(
                "c={c}: {} attempt(s), not {SWEEP_ATTEMPTS}",
                attempts.len()
            ));
        }
        for a in &attempts {
            for side in ["envoy", leg.as_str()] {
                let n = a[side]["n"].as_u64().unwrap_or(0);
                if n < SWEEP_MIN_SAMPLES {
                    bad.push(format!(
                        "c={c}: {side} measured {n} requests, under {SWEEP_MIN_SAMPLES}"
                    ));
                }
            }
        }
    }
    Ok(bad)
}

/// What a soak record breaks, if anything.
fn soak_faults(
    doc: &Value,
    file: &str,
    seconds: u64,
    growth_max: f64,
) -> Result<Vec<String>, String> {
    let mut bad = Vec::new();
    let ran = num(doc, &["seconds"], file)?;
    if ran < seconds {
        bad.push(format!("ran {ran} s, the gate needs {seconds}"));
    }
    for (path, what) in [
        (&["errors"][..], "cached-tenant errors"),
        (
            &["new_tenants", "other_503"][..],
            "new-tenant 503s outside the outage",
        ),
        (
            &["new_tenants", "unexpected"][..],
            "new-tenant answers neither routed nor 503",
        ),
    ] {
        let n = num(doc, path, file)?;
        if n > 0 {
            bad.push(format!("{n} {what}"));
        }
    }
    if num(doc, &["new_tenants", "outage_503"], file)? == 0 {
        bad.push("no new tenant saw the outage".into());
    }
    let memory = doc["memory"]
        .as_object()
        .filter(|m| !m.is_empty())
        .ok_or_else(|| format!("perf: {file} has no memory"))?;
    for (name, m) in memory {
        let g = m["growth_pct"]
            .as_f64()
            .ok_or_else(|| format!("perf: {file} has no memory.{name}.growth_pct"))?;
        if g >= growth_max {
            bad.push(format!("{name} memory grew {g:.1}%, budget {growth_max}%"));
        }
    }
    if !doc["capture"].is_null() {
        for k in ["gap_total", "gap_alert", "dropped", "dead_letters"] {
            let n = num(doc, &["capture", k], file)?;
            if n > 0 {
                bad.push(format!("capture {k} is {n}"));
            }
        }
        let (w, p) = (
            num(doc, &["capture", "writes_ok"], file)?,
            num(doc, &["capture", "published"], file)?,
        );
        if p < w {
            bad.push(format!("capture published {p} of {w} writes"));
        }
    }
    Ok(bad)
}

/// P12-AC2 and AC3, for each backend's soak record.
pub fn soak(root: &Path, seconds: u64, growth_max: f64) -> Outcome {
    let mut bad = Vec::new();
    for file in SOAKS {
        let doc = load(root, file)?;
        let faults = soak_faults(&doc, file, seconds, growth_max)?;
        println!(
            "soak: {file}: {} s, {} requests, {} fault(s)",
            num(&doc, &["seconds"], file)?,
            num(&doc, &["requests"], file)?,
            faults.len()
        );
        bad.extend(faults.into_iter().map(|f| format!("{file}: {f}")));
    }
    if bad.is_empty() {
        Ok(())
    } else {
        Err(format!("soak: {}", bad.join("; ")))
    }
}

/// The cold-start storm called the resolver exactly `calls` times.
pub fn cold_storm(root: &Path, calls: u64) -> Outcome {
    let doc = load(root, COLD_STORM)?;
    let got = num(&doc, &["resolver_calls"], COLD_STORM)?;
    let n = num(&doc, &["requests"], COLD_STORM)?;
    println!("cold storm: {n} requests, {got} resolver call(s)");
    if got == calls && n >= 1000 {
        Ok(())
    } else {
        Err(format!(
            "cold storm: {n} requests made {got} resolver call(s); want {calls} for at least 1000"
        ))
    }
}

#[cfg(test)]
#[path = "perf_tests.rs"]
mod tests;
