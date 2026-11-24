//! `xtask bench`: instruction counts for the hot-path cases in
//! `crates/tpx-bench/benches/instructions.rs`, under valgrind's cachegrind
//! with cache simulation off, so the count is deterministic for a given
//! build and toolchain.
//!
//! Each case runs at 0 and at [`ITERATIONS`] iterations; the difference over
//! [`ITERATIONS`] is the per-call count, with process start-up cancelled out.
//! The result is written to [`RECORD`]. Budgets on these numbers arrive with
//! P07; until then the record is what later phases compare against.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

use serde_json::{Value, json};

use crate::proc::{Outcome, capture, on_path, read};

/// Iterations per measured run.
pub const ITERATIONS: u64 = 1_000;

/// Where the counts are recorded, relative to the workspace root.
pub const RECORD: &str = "crates/tpx-bench/baselines/instructions.json";

/// The `Ir` total from cachegrind's summary on stderr: `==1== I refs: 1,234`.
pub fn parse_irefs(stderr: &str) -> Option<u64> {
    let line = stderr.lines().find(|l| l.contains("I refs:"))?;
    let digits: String = line
        .split("I refs:")
        .nth(1)?
        .chars()
        .filter(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

/// The bench executable from `cargo bench --no-run --message-format=json`.
pub fn executable(cargo_json: &str, target: &str) -> Option<String> {
    cargo_json
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .filter(|v| v["reason"] == "compiler-artifact" && v["target"]["name"] == target)
        .find_map(|v| v["executable"].as_str().map(str::to_owned))
}

/// Per-call instructions from the counts at 0 and at `n` iterations.
pub fn per_call(base: u64, at_n: u64, n: u64) -> Result<u64, String> {
    if n == 0 || at_n <= base {
        return Err(format!(
            "bench: {at_n} instructions at {n} iterations is not above the {base} baseline"
        ));
    }
    Ok((at_n - base).div_ceil(n))
}

/// The record file's text.
/// `rustc` is recorded beside valgrind because a toolchain bump moves every
/// count; a later phase comparing against a budget re-measures rather than
/// trusting this file.
pub fn record(counts: &BTreeMap<String, u64>, valgrind: &str, rustc: &str) -> String {
    let doc = json!({
        "tool": "cachegrind --cache-sim=no",
        "valgrind": valgrind,
        "rustc": rustc,
        "iterations": ITERATIONS,
        "unit": "instructions per call",
        "cases": counts,
    });
    format!(
        "{}\n",
        serde_json::to_string_pretty(&doc).unwrap_or_default()
    )
}

/// The gate check: [`RECORD`] holds a positive count for each case.
pub fn recorded(root: &Path, cases: &[&str]) -> Outcome {
    let path = root.join(RECORD);
    if !path.is_file() {
        return Err(format!(
            "bench: {RECORD} is missing; run `cargo xtask bench`"
        ));
    }
    let doc: Value = serde_json::from_str(&read(&path)?)
        .map_err(|e| format!("bench: {RECORD} is not JSON: {e}"))?;
    let missing: Vec<&str> = cases
        .iter()
        .filter(|c| doc["cases"][**c].as_u64().is_none_or(|n| n == 0))
        .copied()
        .collect();
    if missing.is_empty() {
        println!("bench: {} cases recorded in {RECORD}", cases.len());
        Ok(())
    } else {
        Err(format!(
            "bench: {RECORD} has no count for: {}; run `cargo xtask bench`",
            missing.join(", ")
        ))
    }
}

/// The gate check: each case is recorded at or under its budget. A budget
/// still `None` fails, since a gate that names it expects it set.
pub fn within(root: &Path, budgets: &[(&str, Option<u64>)]) -> Outcome {
    let doc: Value = serde_json::from_str(&read(&root.join(RECORD))?)
        .map_err(|e| format!("bench: {RECORD} is not JSON: {e}"))?;
    let mut over = Vec::new();
    for (case, budget) in budgets {
        let got = doc["cases"][*case].as_u64();
        match (got, budget) {
            (_, None) => over.push(format!("  {case}: no budget set in budgets.rs")),
            (None, _) => over.push(format!("  {case}: not recorded; run `cargo xtask bench`")),
            (Some(n), Some(max)) if n > *max => {
                over.push(format!("  {case}: {n} instructions, budget {max}"));
            }
            _ => {}
        }
    }
    if over.is_empty() {
        println!("bench: {} cases within their budgets", budgets.len());
        Ok(())
    } else {
        Err(format!("bench: over budget:\n{}", over.join("\n")))
    }
}

/// Where the `perf` tier writes the three-leg latency of a cache hit.
pub const THREE_LEG: &str = "target/perf/three-leg.json";

/// The gate check: the module's added p50 and p99 over Envoy alone, from the
/// three-leg record, are within budget. A negative difference is zero.
pub fn three_leg(root: &Path, p50_budget: u64, p99_budget: u64) -> Outcome {
    let get = legs(root, THREE_LEG)?;
    let p50 = get("module", "p50_us")?.saturating_sub(get("envoy", "p50_us")?);
    let p99 = get("module", "p99_us")?.saturating_sub(get("envoy", "p99_us")?);
    println!(
        "three-leg: a hit adds p50 {p50} us (budget {p50_budget}), p99 {p99} us (budget {p99_budget})"
    );
    if p50 <= p50_budget && p99 <= p99_budget {
        Ok(())
    } else {
        Err(format!(
            "three-leg: a hit adds p50 {p50} us, p99 {p99} us; budgets {p50_budget} and {p99_budget}"
        ))
    }
}

/// Where the `perf` tier writes the same record on the ext_proc backend,
/// whose third leg is `extproc` (P11.5).
pub const THREE_LEG_EXTPROC: &str = "target/perf/three-leg-extproc.json";

/// Where the `write` tier records the latency a key adds to a 1 MiB write
/// (P08-AC9).
pub const CMEK_WRITE: &str = "target/perf/cmek-write.json";

/// The gate check: injecting the key adds at most `p50_budget` to a 1 MiB
/// write's p50 over the same write for a grant without `kms`, each net of
/// Envoy alone sending what the module forwards. The added p50 is the
/// median of per-round differences, each round sending every leg back to
/// back; a negative median is zero.
pub fn cmek_write(root: &Path, p50_budget: u64) -> Outcome {
    let get = legs(root, CMEK_WRITE)?;
    let p50 = get("paired_added_p50_us", "")?;
    println!("cmek-write: the key adds p50 {p50} us to a 1 MiB write (budget {p50_budget})");
    if p50 <= p50_budget {
        Ok(())
    } else {
        Err(format!(
            "cmek-write: the key adds p50 {p50} us to a 1 MiB write; budget {p50_budget}"
        ))
    }
}

/// A latency record's reader: `get(leg, percentile)` in microseconds.
pub(crate) fn legs(
    root: &Path,
    file: &str,
) -> Result<impl Fn(&str, &str) -> Result<u64, String>, String> {
    let path = root.join(file);
    if !path.is_file() {
        return Err(format!(
            "perf: {file} is missing; run the Docker tier that writes it (`cargo xtask e2e`)"
        ));
    }
    let doc: Value = serde_json::from_str(&read(&path)?)
        .map_err(|e| format!("perf: {file} is not JSON: {e}"))?;
    let file = file.to_owned();
    // An empty percentile names a top-level number, which may be negative.
    Ok(move |leg: &str, p: &str| {
        let v = if p.is_empty() {
            &doc[leg]
        } else {
            &doc[leg][p]
        };
        v.as_i64().map(|n| n.max(0).cast_unsigned()).ok_or_else(|| {
            let name = if p.is_empty() {
                leg.to_owned()
            } else {
                format!("{leg}.{p}")
            };
            format!("perf: {file} has no {name}")
        })
    })
}

fn cachegrind(exe: &str, case: &str, n: u64) -> Result<u64, String> {
    let out = Command::new("valgrind")
        .args([
            "--tool=cachegrind",
            "--cache-sim=no",
            "--cachegrind-out-file=/dev/null",
            exe,
            case,
            &n.to_string(),
        ])
        .output()
        .map_err(|e| format!("bench: failed to spawn valgrind: {e}"))?;
    let stderr = String::from_utf8_lossy(&out.stderr);
    if !out.status.success() {
        return Err(format!("bench: `{case} {n}` failed: {}", stderr.trim()));
    }
    parse_irefs(&stderr).ok_or_else(|| format!("bench: no `I refs` in valgrind output for {case}"))
}

/// Build the bench in the release profile, measure every case, write the
/// record.
pub fn run(root: &Path) -> Outcome {
    if !on_path("valgrind") {
        return Err("bench: valgrind not found (apt-get install valgrind)".into());
    }
    let json = capture(
        root,
        "cargo",
        &[
            "bench",
            "-p",
            "tpx-bench",
            "--bench",
            "instructions",
            "--no-run",
            "--message-format=json",
        ],
    )?;
    let exe = executable(&json, "instructions")
        .ok_or("bench: cargo did not report the instructions executable")?;
    let valgrind = capture(root, "valgrind", &["--version"])?.trim().to_owned();
    let rustc = capture(root, "rustc", &["--version"])?.trim().to_owned();
    let mut counts = BTreeMap::new();
    for case in capture(root, &exe, &["--list"])?.lines() {
        let base = cachegrind(&exe, case, 0)?;
        let at_n = cachegrind(&exe, case, ITERATIONS)?;
        let n = per_call(base, at_n, ITERATIONS)?;
        println!("bench: {case:<28} {n:>8} instructions");
        counts.insert(case.to_owned(), n);
    }
    let path = root.join(RECORD);
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("bench: {e}"))?;
    }
    std::fs::write(&path, record(&counts, &valgrind, &rustc)).map_err(|e| format!("bench: {e}"))?;
    println!("bench: wrote {RECORD}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proc::testutil::write;

    #[test]
    fn three_leg_judges_the_module_against_envoy_alone() {
        let d = tempfile::tempdir().unwrap();
        let err = three_leg(d.path(), 300, 1_000).unwrap_err();
        assert!(err.contains("missing"), "{err}");
        let leg = |e50: u64, e99: u64, m50: u64, m99: u64| {
            json!({"envoy": {"p50_us": e50, "p99_us": e99},
                   "module": {"p50_us": m50, "p99_us": m99}})
            .to_string()
        };
        write(d.path(), THREE_LEG, &leg(900, 1_700, 1_000, 1_600));
        assert!(three_leg(d.path(), 300, 1_000).is_ok());
        write(d.path(), THREE_LEG, &leg(900, 1_700, 1_300, 1_800));
        let err = three_leg(d.path(), 300, 1_000).unwrap_err();
        assert!(err.contains("p50 400 us"), "{err}");
        write(d.path(), THREE_LEG, &leg(900, 1_000, 1_000, 2_100));
        assert!(three_leg(d.path(), 300, 1_000).is_err());
        write(d.path(), THREE_LEG, "{}");
        assert!(
            three_leg(d.path(), 300, 1_000)
                .unwrap_err()
                .contains("no module.p50_us")
        );
        write(d.path(), THREE_LEG, "nope");
        assert!(
            three_leg(d.path(), 300, 1_000)
                .unwrap_err()
                .contains("not JSON")
        );
    }

    #[test]
    fn the_cmek_write_budget_judges_the_difference_of_p50s() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        assert!(cmek_write(d, 500).unwrap_err().contains("missing"));
        let rec = |added: i64| json!({"paired_added_p50_us": added}).to_string();
        write(d, CMEK_WRITE, &rec(300));
        cmek_write(d, 500).unwrap();
        write(d, CMEK_WRITE, &rec(-40));
        cmek_write(d, 0).unwrap();
        write(d, CMEK_WRITE, &rec(600));
        let err = cmek_write(d, 500).unwrap_err();
        assert!(err.contains("p50 600 us"), "{err}");
        write(d, CMEK_WRITE, r#"{"plain": {}}"#);
        assert!(
            cmek_write(d, 500)
                .unwrap_err()
                .contains("no paired_added_p50_us")
        );
    }

    #[test]
    fn parses_cachegrind_summaries() {
        let out = "==17660== Cachegrind, a cache profiler\n==17660== \n==17660== I refs:        1,316,333\n";
        assert_eq!(parse_irefs(out), Some(1_316_333));
        assert_eq!(parse_irefs("==1== I   refs: 9\n"), None);
        assert_eq!(parse_irefs("nothing here"), None);
    }

    #[test]
    fn finds_the_bench_executable() {
        let json = concat!(
            r#"{"reason":"compiler-artifact","target":{"name":"tpx_core"},"executable":null}"#,
            "\n",
            "not json\n",
            r#"{"reason":"compiler-artifact","target":{"name":"instructions"},"executable":"/t/instructions-1"}"#,
            "\n",
            r#"{"reason":"build-finished","success":true}"#,
        );
        assert_eq!(
            executable(json, "instructions").as_deref(),
            Some("/t/instructions-1")
        );
        assert_eq!(executable(json, "other"), None);
    }

    #[test]
    fn per_call_divides_out_start_up() {
        assert_eq!(per_call(439_218, 1_316_333, 1_000), Ok(878));
        assert!(per_call(10, 10, 1_000).is_err());
        assert!(per_call(10, 20, 0).is_err());
    }

    #[test]
    fn the_gate_needs_every_case_recorded() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        assert!(recorded(d, &["a"]).unwrap_err().contains("missing"));
        write(d, RECORD, "{");
        assert!(recorded(d, &["a"]).unwrap_err().contains("not JSON"));
        let counts = BTreeMap::from([("a".to_owned(), 5), ("z".to_owned(), 0)]);
        write(
            d,
            RECORD,
            &record(&counts, "valgrind-3.22.0", "rustc 1.97.0"),
        );
        recorded(d, &["a"]).unwrap();
        let err = recorded(d, &["a", "b", "z"]).unwrap_err();
        assert!(err.contains("no count for: b, z"), "{err}");
    }

    #[test]
    fn budgets_fail_when_over_unset_or_unrecorded() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        assert!(within(d, &[("a", Some(1))]).is_err());
        let counts = BTreeMap::from([("a".to_owned(), 5)]);
        write(d, RECORD, &record(&counts, "v", "r"));
        within(d, &[("a", Some(5))]).unwrap();
        let err = within(d, &[("a", Some(4)), ("b", Some(9)), ("c", None)]).unwrap_err();
        assert!(err.contains("a: 5 instructions, budget 4"), "{err}");
        assert!(err.contains("b: not recorded"), "{err}");
        assert!(err.contains("c: no budget set"), "{err}");
    }
}
