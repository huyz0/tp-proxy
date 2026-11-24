# 0025. The filter's query-hit budgets are set from P07's first measurement

Status: Accepted
Date: 2026-11-24
Plan decision: D15 in [00-requirements.md](../plan/00-requirements.md), under [0015](0015-thresholds-are-constants.md); P07's gate and P07-AC8

## Context

ADR 0015 left `QUERY_HIT_INSTRUCTIONS` and `QUERY_HIT_ALLOCATIONS` as `None`
until P07 measured the hit path. P07 builds that path. It runs on the Envoy
worker for every request whose tenant is cached: copy the request headers,
classify, look up the cache, rewrite the path, set the cluster, tenant and
namespace headers, put the credential in filter state, and record the
metric.

Both measurements drive a real `Filter` through `tpx_filter::null::NullActions`.
`NullActions` hands out the request headers and does nothing else, so the
count covers only the brain's own work. Two things are not part of it:
what Envoy's C++ header map does when the module sets a header, and the
glue's own allocations per stream (the boxed `TpxFilter`, and the vector
of header views the SDK returns).

- **Instructions.** Measured with `cargo xtask bench` (cachegrind,
  rustc 1.97.0, valgrind 3.22) and recorded in
  `crates/tpx-bench/baselines/instructions.json`:

  | Case | Instructions |
  | --- | --- |
  | `filter_query_hit`: six request headers to `Continue` | 10,674 |
  | `filter_fixture`: building the `NullActions` and the `Filter` alone | 2,417 |
  | `cache_hit` (P06), included in the first | 4,855 |

  So the filter's own share is about 8,300 instructions. The cache lookup is
  more than half of that.
- **Allocations.** `crates/tpx-filter/tests/alloc.rs` counts 3 per hit. Two
  are the compact copy of the request headers (one byte buffer and one span
  table). The third is the rewritten `:path`.

## Decision

- `QUERY_HIT_INSTRUCTIONS = Some(11_800)`. This is the gross
  `filter_query_hit` count, fixture included, plus about 10%. It follows
  ADR 0022's reasoning: a toolchain bump alone should not fail the gate.
- `QUERY_HIT_ALLOCATIONS = Some(3)`. This is the measurement exactly,
  because an allocation count does not drift with the toolchain. The
  allocation test cannot import xtask, so it carries its own copy of the
  number, and an xtask test keeps the two copies equal.
- The P07 gate checks that `filter_query_hit` is within its budget, and
  that the three-leg record's added p50 and p99 are within
  `CACHE_HIT_ADDED_P50_US` and `CACHE_HIT_ADDED_P99_US`. `ci` runs the
  allocation test.

As ADR 0015 says, both budgets only go down without a new ADR.

## Consequences

- At around 10,000 instructions, the filter's work on a hit takes a few
  microseconds of worker time. In P07's first three-leg run on the shared
  sandbox, the module added 44 us at p50 over Envoy alone, and no measurable
  amount at p99. That 44 us includes Envoy's own work for the module and the
  route-cache clear.
- Removing the path allocation (writing the rewrite into a reused buffer)
  or merging the header copy into one buffer would each lower the
  allocation budget by one. P12 can do either if the harness shows it
  matters.

## Alternatives rejected

**Count through `FakeActions`.** Rejected because the fake copies every
header it is given into owned strings. That would double the allocation
count and add instructions that the module never runs.

**Budget the net count (hit minus fixture).** Rejected because the gate
compares single recorded cases. The fixture case is recorded next to the
hit so that a reader can subtract it.
