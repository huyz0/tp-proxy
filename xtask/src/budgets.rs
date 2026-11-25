//! Thresholds, as constants (ADR 0015). Changing any number in this file needs
//! an ADR in the same commit. Nothing reads these from the environment or a
//! config file, so no run can loosen them.

use std::path::Path;

use crate::proc::{Outcome, read, rel, rust_sources};

/// Maximum lines in one source file under `crates/` or `xtask/`, unless the file
/// carries a `// JUSTIFY:` line saying why it cannot be split.
pub const FILE_LINE_BUDGET: usize = 400;

/// Line coverage floor for the pure crates, in percent.
pub const COVERAGE_PURE: f64 = 95.0;

/// Line coverage floor for binaries, I/O shells and tooling, in percent.
pub const COVERAGE_SHELL: f64 = 85.0;

/// Added p50 latency on a cache hit over Envoy alone, in microseconds.
pub const CACHE_HIT_ADDED_P50_US: u64 = 300;

/// Added p99 latency on a cache hit over Envoy alone, in microseconds.
pub const CACHE_HIT_ADDED_P99_US: u64 = 1_000;

/// Added p50 on a cache miss beyond the resolver's own latency, in microseconds.
pub const CACHE_MISS_ADDED_P50_US: u64 = 500;

/// Added p50 for a 1 MiB CMEK write over the same write without CMEK, in microseconds.
pub const CMEK_WRITE_ADDED_P50_US: u64 = 500;

/// Write p50 with capture on versus off, in microseconds: the side stream's
/// two round trips and the spool's fsync (ADR 0031, measured in P13.8).
pub const CAPTURE_ADDED_P50_US: u64 = 2_000;

/// Resolver calls for 1,000 concurrent cold requests for one tenant.
pub const COLD_STORM_RESOLVER_CALLS: u64 = 1;

/// Tail amplification p99 / p50 across the concurrency sweep.
pub const TAIL_AMPLIFICATION_MAX: f64 = 5.0;

/// Attempts each sweep level must record to be judged (ADR 0029).
pub const SWEEP_ATTEMPTS: usize = 3;

/// Requests per leg an attempt must hold to be judged at all.
pub const SWEEP_MIN_SAMPLES: u64 = 1_000;

/// Seconds a soak must run for the gate to judge it (P12-AC2).
pub const SOAK_SECONDS: u64 = 1_800;

/// Memory growth after warm-up over a soak, in percent (P12-AC2).
pub const SOAK_MEMORY_GROWTH_PCT: f64 = 5.0;

/// Instructions for the filter's cache-hit query path, request headers to
/// routed (`filter_query_hit`). Set in P07 (ADR 0025); only goes down.
pub const QUERY_HIT_INSTRUCTIONS: Option<u64> = Some(11_800);
/// Heap allocations for the same hit, held by `tpx-filter/tests/alloc.rs`,
/// whose own constant a test here keeps equal. Set in P07, lowered to 0 in
/// P12.11 (ADR 0025).
pub const QUERY_HIT_ALLOCATIONS: Option<u64> = Some(0);
/// Heap allocations for a write on a cache hit, headers to the body
/// forwarded, with the tenant's key inserted and without, whole or in eight
/// events, on a warm worker: the scanner's box, which held inline cost a
/// query hit more than it saves a write. Held by
/// `tpx-filter/tests/alloc_write.rs`, whose own constant a test here keeps
/// equal. Set in P12.12 (ADR 0025).
pub const WRITE_HIT_ALLOCATIONS: Option<u64> = Some(1);
/// Write scan instructions per KiB of number-heavy rows, the steady state of a
/// large write (`scan_vectors_per_kib`). Set in P04 (ADR 0022).
pub const WRITE_SCAN_INSTRUCTIONS_PER_KIB: Option<u64> = Some(4_600);
/// Write scan instructions per KiB of string-heavy rows
/// (`scan_text_per_kib`). Set in P04 (ADR 0022).
pub const WRITE_SCAN_TEXT_INSTRUCTIONS_PER_KIB: Option<u64> = Some(13_200);
/// Instructions to scan a whole 1 KiB write and insert the encryption member,
/// scanner set-up included (`scan_body_1kib_insert`). Set in P04 (ADR 0022).
pub const WRITE_INSERT_INSTRUCTIONS_1KIB: Option<u64> = Some(8_200);

/// Seconds each fuzz target runs in a phase gate: P04's "a 10-minute fuzz run
/// per target with no findings".
pub const FUZZ_GATE_SECONDS: u64 = 600;

/// Every threshold with its value, printed by `cargo xtask budgets` so there is
/// one place to read the numbers.
pub fn table() -> Vec<(&'static str, String)> {
    let opt = |v: Option<u64>| v.map_or_else(|| "unset".to_owned(), |n| n.to_string());
    vec![
        ("file lines", FILE_LINE_BUDGET.to_string()),
        ("coverage, pure crates (%)", COVERAGE_PURE.to_string()),
        ("coverage, shells (%)", COVERAGE_SHELL.to_string()),
        (
            "cache hit added p50 (us)",
            CACHE_HIT_ADDED_P50_US.to_string(),
        ),
        (
            "cache hit added p99 (us)",
            CACHE_HIT_ADDED_P99_US.to_string(),
        ),
        (
            "cache miss added p50 (us)",
            CACHE_MISS_ADDED_P50_US.to_string(),
        ),
        (
            "CMEK 1 MiB write added p50 (us)",
            CMEK_WRITE_ADDED_P50_US.to_string(),
        ),
        ("capture added p50 (us)", CAPTURE_ADDED_P50_US.to_string()),
        (
            "cold storm resolver calls",
            COLD_STORM_RESOLVER_CALLS.to_string(),
        ),
        (
            "tail amplification p99/p50",
            TAIL_AMPLIFICATION_MAX.to_string(),
        ),
        ("soak seconds", SOAK_SECONDS.to_string()),
        ("soak memory growth (%)", SOAK_MEMORY_GROWTH_PCT.to_string()),
        ("query hit instructions", opt(QUERY_HIT_INSTRUCTIONS)),
        ("query hit allocations", opt(QUERY_HIT_ALLOCATIONS)),
        ("write hit allocations", opt(WRITE_HIT_ALLOCATIONS)),
        (
            "write scan instructions per KiB",
            opt(WRITE_SCAN_INSTRUCTIONS_PER_KIB),
        ),
        (
            "write scan instructions per KiB, text",
            opt(WRITE_SCAN_TEXT_INSTRUCTIONS_PER_KIB),
        ),
        (
            "write insert instructions, 1 KiB body",
            opt(WRITE_INSERT_INSTRUCTIONS_1KIB),
        ),
        (
            "fuzz seconds per target, gate",
            FUZZ_GATE_SECONDS.to_string(),
        ),
    ]
}

/// Fail when a source file is over [`FILE_LINE_BUDGET`] without a `// JUSTIFY:`.
pub fn check(root: &Path) -> Outcome {
    let mut over = Vec::new();
    for dir in ["crates", "xtask"] {
        for path in rust_sources(&root.join(dir)) {
            let text = read(&path)?;
            let lines = text.lines().count();
            if lines > FILE_LINE_BUDGET && !text.contains("// JUSTIFY:") {
                over.push(format!("  {} ({lines} lines)", rel(root, &path)));
            }
        }
    }
    for (name, value) in table() {
        println!("budgets: {name:<34} {value}");
    }
    if over.is_empty() {
        println!("budgets: every source file within {FILE_LINE_BUDGET} lines");
        Ok(())
    } else {
        Err(format!(
            "budgets: files over {FILE_LINE_BUDGET} lines without a `// JUSTIFY:` line:\n{}",
            over.join("\n")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proc::testutil::write;

    #[test]
    fn long_file_fails_naming_it_unless_justified() {
        let dir = tempfile::tempdir().unwrap();
        let long = "// x\n".repeat(FILE_LINE_BUDGET + 1);
        write(dir.path(), "crates/a/src/lib.rs", "fn a() {}\n");
        assert!(check(dir.path()).is_ok());
        write(dir.path(), "crates/a/src/big.rs", &long);
        let err = check(dir.path()).unwrap_err();
        assert!(err.contains("crates/a/src/big.rs"), "{err}");
        write(
            dir.path(),
            "crates/a/src/big.rs",
            &format!("// JUSTIFY: one table\n{long}"),
        );
        assert!(check(dir.path()).is_ok());
    }

    #[test]
    fn thresholds_are_the_planned_numbers() {
        assert!((COVERAGE_PURE - 95.0).abs() < f64::EPSILON);
        assert!((COVERAGE_SHELL - 85.0).abs() < f64::EPSILON);
        assert_eq!(CACHE_HIT_ADDED_P99_US, 1_000);
        assert_eq!(COLD_STORM_RESOLVER_CALLS, 1);
        assert_eq!(FUZZ_GATE_SECONDS, 600);
        assert_eq!(SOAK_SECONDS, 1_800);
        assert!((SOAK_MEMORY_GROWTH_PCT - 5.0).abs() < f64::EPSILON);
        let table = table();
        assert!(
            table
                .iter()
                .any(|(k, v)| *k == "query hit instructions" && v == "11800")
        );
    }

    /// The allocation test cannot import this crate, so it carries its own
    /// copy of the budget; this keeps the two equal.
    #[test]
    fn the_allocation_test_holds_the_query_hit_budget() {
        let root = crate::proc::workspace_root();
        let text = read(&root.join("crates/tpx-filter/tests/alloc.rs")).unwrap();
        let want = format!(
            "const QUERY_HIT_ALLOCATIONS: usize = {};",
            QUERY_HIT_ALLOCATIONS.unwrap()
        );
        assert!(text.contains(&want), "tests/alloc.rs lacks `{want}`");
    }

    /// The same for the write allocation test.
    #[test]
    fn the_write_allocation_test_holds_the_write_hit_budget() {
        let root = crate::proc::workspace_root();
        let text = read(&root.join("crates/tpx-filter/tests/alloc_write.rs")).unwrap();
        let want = format!(
            "const WRITE_HIT_ALLOCATIONS: usize = {};",
            WRITE_HIT_ALLOCATIONS.unwrap()
        );
        assert!(text.contains(&want), "tests/alloc_write.rs lacks `{want}`");
    }
}
