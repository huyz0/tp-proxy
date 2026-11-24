//! `xtask coverage [crate]`: line coverage per crate from tier 1 tests, against
//! the constants in `budgets.rs`. Each crate must hold its floor on its own; a
//! well-tested crate cannot carry a poorly tested one.

use std::collections::BTreeMap;
use std::path::Path;

use serde_json::Value;

use crate::budgets::{COVERAGE_PURE, COVERAGE_SHELL};
use crate::proc::{Outcome, capture, on_path};
use crate::sansio::PURE;

/// The floor for `krate`, in percent.
pub fn floor(krate: &str) -> f64 {
    if PURE.contains(&krate) {
        COVERAGE_PURE
    } else {
        COVERAGE_SHELL
    }
}

/// Covered and total lines per crate, from `cargo llvm-cov --json` output.
pub fn per_crate(root: &Path, json: &Value) -> BTreeMap<String, (u64, u64)> {
    let root = root.to_string_lossy().replace('\\', "/");
    let mut out: BTreeMap<String, (u64, u64)> = BTreeMap::new();
    let files = json["data"][0]["files"].as_array().into_iter().flatten();
    for f in files {
        let name = f["filename"]
            .as_str()
            .unwrap_or_default()
            .replace('\\', "/");
        let Some(rel) = name.strip_prefix(&root).map(|r| r.trim_start_matches('/')) else {
            continue;
        };
        let krate = match rel.split('/').collect::<Vec<_>>().as_slice() {
            ["crates", krate, ..] => (*krate).to_owned(),
            [top, _, ..] => (*top).to_owned(),
            _ => continue,
        };
        let lines = &f["summary"]["lines"];
        let entry = out.entry(krate).or_default();
        entry.0 += lines["covered"].as_u64().unwrap_or(0);
        entry.1 += lines["count"].as_u64().unwrap_or(0);
    }
    out
}

/// Judge each crate against its floor. A crate with no instrumented lines has
/// no code yet and passes.
pub fn judge(per_crate: &BTreeMap<String, (u64, u64)>) -> Outcome {
    let mut below = Vec::new();
    for (krate, (covered, total)) in per_crate {
        #[allow(clippy::cast_precision_loss)]
        let pct = if *total == 0 {
            100.0
        } else {
            *covered as f64 * 100.0 / *total as f64
        };
        let floor = floor(krate);
        println!("coverage: {krate:<20} {pct:6.2}% of {total} lines (floor {floor}%)");
        if pct < floor {
            below.push(format!("  {krate}: {pct:.2}% < {floor}%"));
        }
    }
    if below.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "coverage: below the floor (write tests; never lower a floor, ADR 0015):\n{}",
            below.join("\n")
        ))
    }
}

/// Run the instrumented tests and judge every crate, or one.
pub fn check(root: &Path, krate: Option<&str>) -> Outcome {
    if !on_path("cargo-llvm-cov") {
        return Err(
            "coverage: cargo-llvm-cov not found (cargo install cargo-llvm-cov --locked)".into(),
        );
    }
    let scope = krate.map_or(vec!["--workspace"], |k| vec!["--package", k]);
    let mut args = vec!["llvm-cov"];
    args.extend(scope);
    args.extend(["--json", "--summary-only"]);
    let out = capture(root, "cargo", &args)?;
    let json: Value = serde_json::from_str(&out).map_err(|e| format!("coverage: bad JSON: {e}"))?;
    let mut all = per_crate(root, &json);
    if let Some(k) = krate {
        all.retain(|name, _| name == k);
    }
    judge(&all)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn file(name: &str, covered: u64, count: u64) -> Value {
        json!({"filename": name, "summary": {"lines": {"covered": covered, "count": count}}})
    }

    #[test]
    fn lines_are_summed_per_crate_and_judged_against_each_floor() {
        let root = Path::new("/w");
        let json = json!({"data": [{"files": [
            file("/w/crates/tpx-core/src/a.rs", 90, 100),
            file("/w/crates/tpx-core/src/b.rs", 10, 10),
            file("/w/crates/tpx-bridge/src/main.rs", 86, 100),
            file("/w/xtask/src/main.rs", 50, 100),
            file("/elsewhere/dep.rs", 0, 100),
        ]}]});
        let per = per_crate(root, &json);
        assert_eq!(per["tpx-core"], (100, 110));
        assert_eq!(per.len(), 3);
        let err = judge(&per).unwrap_err();
        assert!(err.contains("tpx-core: 90.91% < 95%"), "{err}");
        assert!(err.contains("xtask: 50.00% < 85%"), "{err}");
        assert!(!err.contains("tpx-bridge"), "{err}");
    }

    #[test]
    fn pure_crates_hold_the_higher_floor_and_empty_crates_pass() {
        assert!((floor("tpx-filter") - COVERAGE_PURE).abs() < f64::EPSILON);
        assert!((floor("tpx-bridge") - COVERAGE_SHELL).abs() < f64::EPSILON);
        let mut per = BTreeMap::new();
        per.insert("tpx-json".to_owned(), (0, 0));
        assert!(judge(&per).is_ok());
    }
}
