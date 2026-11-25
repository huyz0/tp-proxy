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

## Amendment (P12.11): the hit allocates nothing

`QUERY_HIT_ALLOCATIONS` goes from 3 to 0, the new measurement exactly.

The three allocations were the request header copy (two buffers) and the
rewritten `:path`. Each now comes from a free list that belongs to the
thread (`tpx-filter/src/pool.rs`): a `thread_local` `Vec` behind a
`RefCell`, with no lock and no atomic. In the module, Envoy runs each
filter on one worker for its whole life, so a buffer goes back to the list
it came from. Under ext_proc, a stream's state can be dropped on another
tokio worker, and its buffers then join that thread's lists. That is still
correct and still bounded. A buffer goes back when the request's headers are
dropped. The header bytes are zeroed first, because they hold the client's
credential, and a test sees the wipe run. The wipe is one `memset` kept
by `black_box`. `zeroize`'s byte-at-a-time volatile writes cost about 250
instructions a hit.

Each list keeps at most 64 buffers, and none over 16 KiB. A kept buffer is
not shrunk and lives as long as its thread, so a thread holds at most
3 MiB (three lists of 1 MiB). With real headers of a few KiB it holds
far less. A larger header copy is freed and does not stay on the worker.
`tpx_route::rewrite_path_into` writes a namespace route's rewrite into the
reused buffer. A list route's rewrite (`rewrite_list_path`) still allocates
its own string, which no budgeted hit takes.

The first hit on a worker still allocates, as before. The allocation test
takes the least of five rounds of 1,000 hits, so it counts a warm worker.

Measured on the 2-CPU capacity split, two runs each of main and of this
change, cache-hit queries at saturation:

| Clients | main, requests/s | P12.11, requests/s | main p99 | P12.11 p99 |
|---|---|---|---|---|
| 16 | 19,304 / 17,986 | 18,860 / 17,672 | 1.9 / 2.3 ms | 2.1 / 2.0 ms |
| 64 | 22,461 / 18,603 | 22,672 / 22,590 | 6.1 / 8.0 ms | 5.7 / 6.0 ms |
| 256 | 22,228 / 20,568 | 22,035 / 22,395 | 20.7 / 22.1 ms | 20.4 / 24.6 ms |

Envoy alone varied by up to 15% between the same runs. The differences are
within that noise, and neither throughput nor p99 moved in one direction.
The mixed run (32 query clients and captured bulk writes) also matched
main: query p99 was 53.5 against 51.8 ms with 2 MiB writes, 22.7 against
24.9 ms with 19 MiB writes, and 12.6 against 14.3 ms with 97 MiB writes.
`filter_query_hit` went from 10,740 to 10,698 instructions, including the wipe.
