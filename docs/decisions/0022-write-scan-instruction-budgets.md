# 0022. Write-scan instruction budgets are set from P04's first measurement

Status: Accepted
Date: 2026-11-24
Plan decision: D15 in [00-requirements.md](../plan/00-requirements.md), under [0015](0015-thresholds-are-constants.md); P04's gate

## Context

ADR 0015 makes every threshold a constant and left the write-scan budget as
`None` until "P08 measures it". P04's gate asks for its bench numbers to be
recorded as budgets, and P04 is where the scanner is built, so the first
measurement is here. A scanner change in P08 should then be compared against a
number rather than against nothing.

Measured with `cargo xtask bench` (cachegrind, rustc 1.97.0, valgrind 3.22),
recorded in `crates/tpx-bench/baselines/instructions.json`:

| Case | Instructions |
| --- | --- |
| `scan_vectors_per_kib`: 1 KiB of `{"id":N,"vector":[24 floats]}` rows, mid-array | 4,188 |
| `scan_text_per_kib`: 1 KiB of rows with three string fields and escapes | 12,001 |
| `scan_body_1kib`: a whole 1 KiB write, set-up included | 5,702 |
| `scan_body_1kib_insert`: the same with the encryption member inserted | 7,471 |
| `scan_copy_rewrite`: a copy body with its source mapped | 9,048 |

## Decision

Three budgets join `xtask/src/budgets.rs`, each about 10% above the first
measurement so a toolchain bump does not fail the gate by itself:

- `WRITE_SCAN_INSTRUCTIONS_PER_KIB = 4_600` for `scan_vectors_per_kib`;
- `WRITE_SCAN_TEXT_INSTRUCTIONS_PER_KIB = 13_200` for `scan_text_per_kib`;
- `WRITE_INSERT_INSTRUCTIONS_1KIB = 8_200` for `scan_body_1kib_insert`.

`FUZZ_GATE_SECONDS = 600` joins them as the per-target fuzz time in a gate.
The P04 gate checks the record against the three budgets. As ADR 0015 says,
they only go down without a new ADR.

## Consequences

- At about 4 instructions a byte, a 1 MiB number-heavy write costs roughly
  4 million instructions to scan, spread over its chunks as they stream; the
  added latency is the scan of the last chunk, not of the body.
- String-heavy bodies cost about three times as much per byte, because each
  string start and end is a branch out of the eight-byte skip. A
  simdjson-style pass over quote and backslash masks could cut both numbers;
  that belongs to P12 if the harness shows it matters.
- P08 measures the module path end to end against
  `CMEK_WRITE_ADDED_P50_US` and may lower these budgets.

## Alternatives rejected

**Leave the budgets to P08 as the plan first said.** Rejected because P04's
gate asks for them, and a scanner with no recorded budget can regress in P08
unnoticed.

**Set the budgets exactly at the measurement.** Rejected because counts move a
few percent with a toolchain bump, which would make an unrelated bump an ADR.
