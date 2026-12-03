//! The gate table: one row per phase. A phase adds its own row in its pull
//! request.

use super::Check;
use crate::budgets::{
    CACHE_HIT_ADDED_P50_US, CACHE_HIT_ADDED_P99_US, CACHE_MISS_ADDED_P50_US, CAPTURE_ADDED_P50_US,
    CMEK_WRITE_ADDED_P50_US, COLD_STORM_RESOLVER_CALLS, FUZZ_GATE_SECONDS, QUERY_HIT_INSTRUCTIONS,
    SOAK_MEMORY_GROWTH_PCT, SOAK_SECONDS, TAIL_AMPLIFICATION_MAX, WRITE_INSERT_INSTRUCTIONS_1KIB,
    WRITE_SCAN_INSTRUCTIONS_PER_KIB, WRITE_SCAN_TEXT_INSTRUCTIONS_PER_KIB,
};

/// The gate table.
pub const GATES: &[(&str, &[Check])] = &[
    (
        "P00",
        &[
            Check::Ci,
            Check::Coverage(&["xtask"]),
            Check::Traced,
            Check::Adrs(15),
            Check::Skills(&["tdd", "spec", "adr", "next-task", "review"]),
        ],
    ),
    // P01 is a spike: its probes need Docker and run with `--ignored`
    // (spikes/p01-envoy), so the gate checks the decisions that record them.
    (
        "P01",
        &[
            Check::Ci,
            Check::Adrs(19),
            Check::Measured(&["0016", "0017", "0018", "0019"]),
        ],
    ),
    // P02: the mocks and the harness. Coverage holds the binary floor (85%)
    // for the mock and the testkit, and the `mocks` Docker tier must pass.
    (
        "P02",
        &[
            Check::Ci,
            Check::Coverage(&["tpx-mock-tpuf", "tpx-testkit"]),
            Check::E2e(&["mocks"]),
            Check::Traced,
        ],
    ),
    (
        "P03",
        &[
            Check::Ci,
            Check::Coverage(&["tpx-core", "tpx-route"]),
            Check::Traced,
            Check::Benches(&[
                "classify_query",
                "classify_poll_operation",
                "classify_list",
                "classify_unknown",
                "rewrite_query",
                "rewrite_list",
            ]),
        ],
    ),
    // The fuzz run comes last: it takes 10 minutes per target.
    (
        "P04",
        &[
            Check::Ci,
            Check::Coverage(&["tpx-json"]),
            Check::Traced,
            Check::Benches(&[
                "scan_vectors_per_kib",
                "scan_text_per_kib",
                "scan_body_1kib",
                "scan_body_1kib_insert",
                "scan_copy_rewrite",
            ]),
            Check::BenchBudgets(&[
                ("scan_vectors_per_kib", WRITE_SCAN_INSTRUCTIONS_PER_KIB),
                ("scan_text_per_kib", WRITE_SCAN_TEXT_INSTRUCTIONS_PER_KIB),
                ("scan_body_1kib_insert", WRITE_INSERT_INSTRUCTIONS_1KIB),
            ]),
            Check::Fuzz(FUZZ_GATE_SECONDS),
        ],
    ),
    // The integration tests live in the mock's crate, which depends on the
    // client; they drive the real client against the real mock.
    (
        "P05",
        &[
            Check::Ci,
            Check::FrozenProto("proto/tpx/resolver/v1/resolver.proto"),
            Check::Traced,
            Check::Coverage(&["tpx-resolver"]),
            Check::Integration(&["tpx-mock-resolver"]),
        ],
    ),
    // The allocation test for a hit (tpx-cache/tests/alloc.rs) runs inside
    // `ci`, which runs every test in the workspace.
    (
        "P06",
        &[
            Check::Ci,
            Check::Coverage(&["tpx-cache"]),
            Check::Traced,
            Check::Benches(&["cache_hit", "cache_miss"]),
        ],
    ),
    // The perf tier writes the three-leg record, so it runs before the
    // check that reads it. The allocation budget is held by
    // tpx-filter/tests/alloc.rs, which `ci` runs.
    (
        "P07",
        &[
            Check::Ci,
            Check::Coverage(&["tpx-filter"]),
            Check::Traced,
            Check::Benches(&["filter_query_hit", "filter_fixture"]),
            Check::BenchBudgets(&[("filter_query_hit", QUERY_HIT_INSTRUCTIONS)]),
            Check::E2e(&["read", "perf"]),
            Check::ThreeLeg {
                p50_us: CACHE_HIT_ADDED_P50_US,
                p99_us: CACHE_HIT_ADDED_P99_US,
            },
        ],
    ),
    // P08: the scan budgets set in P04 still hold through the suspension
    // change, the filter's write cases are recorded, the Docker tiers pass
    // (prove mode is in `isolation`), and the write tier's CMEK record is
    // judged after it is written.
    (
        "P08",
        &[
            Check::Ci,
            Check::Coverage(&["tpx-filter", "tpx-json"]),
            Check::Traced,
            Check::Benches(&[
                "filter_write_1kib_cmek",
                "filter_write_1kib",
                "filter_write_fixture",
                "scan_copy_rewrite",
            ]),
            Check::BenchBudgets(&[
                ("scan_vectors_per_kib", WRITE_SCAN_INSTRUCTIONS_PER_KIB),
                ("scan_text_per_kib", WRITE_SCAN_TEXT_INSTRUCTIONS_PER_KIB),
                ("scan_body_1kib_insert", WRITE_INSERT_INSTRUCTIONS_1KIB),
                ("filter_query_hit", QUERY_HIT_INSTRUCTIONS),
            ]),
            Check::E2e(&["write", "isolation"]),
            Check::CmekWrite {
                p50_us: CMEK_WRITE_ADDED_P50_US,
            },
        ],
    ),
    // P09: the bridge's own crate and the record in tpx-core hold their
    // floors, every criterion is traced, the capture tier passes (prove
    // mode included) and writes the latency record judged after it.
    (
        "P09",
        &[
            Check::Ci,
            Check::Coverage(&["tpx-bridge", "tpx-core"]),
            Check::Traced,
            Check::E2e(&["capture"]),
            Check::CaptureWrite {
                p50_us: CAPTURE_ADDED_P50_US,
            },
        ],
    ),
    // P10: the replayer's crate holds its floor, every criterion is
    // traced, and the replay tier passes: captured writes replayed through
    // Envoy under another identity, a resume, a tampered claim check, and
    // the backfill recipe.
    (
        "P10",
        &[
            Check::Ci,
            Check::Coverage(&["tpx-replay"]),
            Check::Traced,
            Check::E2e(&["replay"]),
        ],
    ),
    // P11: the shared tiers on both backends, the ext_proc tier (crash,
    // region b, memory), and the three-leg record on each, perf first so
    // the comparison reads fresh records.
    (
        "P11",
        &[
            Check::Ci,
            Check::Coverage(&["tpx-extproc"]),
            Check::Traced,
            Check::E2e(&[
                "read",
                "perf",
                "write",
                "isolation",
                "read --backend extproc",
                "perf --backend extproc",
                "write --backend extproc",
                "isolation --backend extproc",
                "extproc",
            ]),
            Check::BackendComparison,
        ],
    ),
    // P12: every earlier gate (each distinct check once), prove mode, the
    // guide's configs, the release dry run, and the scale tier on both
    // backends writing the sweep, storm and soak records judged after it
    // (ADR 0029).
    (
        "P12",
        &[
            Check::Ci,
            Check::Previous,
            Check::Coverage(&["tpx-replay", "tpx-bridge", "tpx-testkit", "xtask"]),
            Check::Traced,
            Check::Prove,
            Check::E2e(&["docs", "scale", "scale --backend extproc"]),
            Check::ReleaseDryRun,
            Check::Sweep {
                p99_us: CACHE_HIT_ADDED_P99_US,
                tail: TAIL_AMPLIFICATION_MAX,
            },
            Check::ColdStorm(COLD_STORM_RESOLVER_CALLS),
            Check::Soak {
                seconds: SOAK_SECONDS,
                growth_pct: SOAK_MEMORY_GROWTH_PCT,
            },
        ],
    ), // P13: captured writes wait for the bridge (ADR 0031). The filter and
    // the bridge hold their floors, every criterion is traced, and the
    // capture tier passes and writes the latency record judged after it.
    (
        "P13",
        &[
            Check::Ci,
            Check::Coverage(&["tpx-filter", "tpx-bridge"]),
            Check::Traced,
            Check::E2e(&["capture"]),
            Check::CaptureWrite {
                p50_us: CAPTURE_ADDED_P50_US,
            },
        ],
    ), // P14: review fixes for isolation and durability. The cache, the
    // filter and the bridge hold their floors and every criterion is traced.
    (
        "P14",
        &[
            Check::Ci,
            Check::Coverage(&["tpx-cache", "tpx-filter", "tpx-bridge"]),
            Check::Traced,
        ],
    ),
    // P15: records applied straight to turbopuffer (ADR 0033). The new
    // crate holds its floor and every criterion is traced; its tier is
    // tier 1, against the mock's router and a loopback socket.
    (
        "P15",
        &[Check::Ci, Check::Coverage(&["tpx-apply"]), Check::Traced],
    ),
    // P16: review fixes for capture under load. The filter and the bridge
    // hold their floors, every criterion is traced, and capture still
    // works end to end within its latency budget.
    (
        "P16",
        &[
            Check::Ci,
            Check::Coverage(&["tpx-filter", "tpx-bridge"]),
            Check::Traced,
            Check::E2e(&["capture"]),
            Check::CaptureWrite {
                p50_us: CAPTURE_ADDED_P50_US,
            },
        ],
    ),
    // P17: review fixes, the remaining high findings. The changed crates
    // hold their floors, every criterion is traced, and the tiers the
    // fixes touch pass on both backends.
    (
        "P17",
        &[
            Check::Ci,
            Check::Coverage(&[
                "tpx-resolver",
                "tpx-mock-resolver",
                "tpx-route",
                "tpx-filter",
                "tpx-extproc",
                "tpx-bridge",
                "tpx-testkit",
            ]),
            Check::Traced,
            Check::E2e(&[
                "read",
                "read --backend extproc",
                "write",
                "write --backend extproc",
                "isolation",
                "isolation --backend extproc",
                "capture",
                "capture --backend extproc",
            ]),
            // Judged on the last run's record: capture on ext_proc.
            Check::CaptureWrite {
                p50_us: CAPTURE_ADDED_P50_US,
            },
        ],
    ),
    // P18: review fixes, the medium and low findings. The changed crates
    // hold their floors, every criterion is traced, and the tiers the
    // fixes touch pass on both backends.
    (
        "P18",
        &[
            Check::Ci,
            Check::Coverage(&[
                "tpx-core",
                "tpx-route",
                "tpx-filter",
                "tpx-extproc",
                "tpx-bridge",
                "tpx-testkit",
            ]),
            Check::Traced,
            Check::E2e(&[
                "read",
                "read --backend extproc",
                "write",
                "write --backend extproc",
                "isolation",
                "isolation --backend extproc",
                "capture",
                "capture --backend extproc",
            ]),
            Check::CaptureWrite {
                p50_us: CAPTURE_ADDED_P50_US,
            },
        ],
    ),
    // P19: the review's follow-ups. The new tiers' tests pass on both
    // backends; the perf, capacity and scale tiers run, and the judges read
    // what they recorded: the hit and the miss, the sweep, the storm, and
    // a soak with capture on on both backends.
    (
        "P19",
        &[
            Check::Ci,
            Check::Coverage(&["tpx-cache", "tpx-testkit", "xtask"]),
            Check::Traced,
            Check::E2e(&[
                "read",
                "read --backend extproc",
                "capture",
                "capture --backend extproc",
                "perf",
                "capacity",
                "scale",
                "scale --backend extproc",
            ]),
            Check::CaptureWrite {
                p50_us: CAPTURE_ADDED_P50_US,
            },
            Check::ThreeLeg {
                p50_us: CACHE_HIT_ADDED_P50_US,
                p99_us: CACHE_HIT_ADDED_P99_US,
            },
            Check::CacheMiss {
                p50_us: CACHE_MISS_ADDED_P50_US,
            },
            Check::Sweep {
                p99_us: CACHE_HIT_ADDED_P99_US,
                tail: TAIL_AMPLIFICATION_MAX,
            },
            Check::ColdStorm(COLD_STORM_RESOLVER_CALLS),
            Check::Soak {
                seconds: SOAK_SECONDS,
                growth_pct: SOAK_MEMORY_GROWTH_PCT,
            },
        ],
    ),
];

#[cfg(test)]
#[path = "gate_table_tests.rs"]
mod tests;
