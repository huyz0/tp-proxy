# Concurrency sweep

P12-AC1: the cache-hit latency the brain adds over Envoy alone, at 1, 8,
32 and 128 concurrent clients. Measured by the `scale` tier
(`p12_ac1_the_concurrency_sweep_is_recorded`, records
`target/perf/sweep.json` and `sweep-extproc.json`) and judged by
`cargo xtask gate P12` against `CACHE_HIT_ADDED_P99_US` (1 ms) and
`TAIL_AMPLIFICATION_MAX` (5). [ADR 0029](../../decisions/0029-the-sweep-is-judged-below-saturation-and-the-soak-by-its-record.md)
says how: below saturation, request-interleaved, best of three attempts per
level.

The numbers here are from the P12 gate run of 2026-11-25, on the shared
4-vCPU sandbox with Envoy on one worker. [capacity.md](capacity.md) has
the throughput on pinned CPUs.

## How it runs

First 128 clients query back to back, alternating request by request
between Envoy alone and the brain on a cache hit, which gives both legs'
saturated throughput. Then at each level `c` clients share a quarter of
that rate, paced and staggered, three 10-second attempts a level.

## Module (the judged backend)

Saturated: 8,942 requests a second over both legs, with the two legs' p50
13.8 ms and p99 26.5 ms, the same within 0.1 ms: at saturation, the queue
is what is measured. The levels then run at 2,236 a second.

| Clients | Envoy alone p50 / p99 (µs) | Module p50 / p99 (µs) | Added p99 per attempt (µs) | Tail amplification per attempt |
|---|---|---|---|---|
| 1 | 1,128 / 1,779 | 1,190 / 1,891 | 112, 51, 35 | 1.59, 1.55, 1.55 |
| 8 | 1,536 / 3,511 | 1,566 / 3,593 | 82, 22, 31 | 2.29, 2.28, 2.23 |
| 32 | 1,559 / 5,123 | 1,586 / 5,163 | 40, 0, 107 | 3.26, 2.32, 2.37 |
| 128 | 1,420 / 2,990 | 1,427 / 2,956 | 0, 0, 0 | 2.07, 3.94, 2.65 |

The p50 and p99 columns are the first attempt. Each attempt holds 3,800 to
11,200 requests a leg. The best attempt at every level adds at most 35 µs
to p99 against a 1 ms budget, and the worst attempt anywhere adds 112 µs.
Tail amplification stays under 4 against a budget of 5. A 0 means the
module's p99 was at or under Envoy alone's in that attempt.

The latencies themselves, about 1.1 to 1.6 ms p50 for Envoy alone, are
the sandbox's: the load generator, Docker's bridge and the mock all share
four vCPUs with Envoy. What the sweep measures is the difference between
the legs. On the three-leg benchmark the module adds 30 µs p50 and 55 µs
p99 to a cache hit.

## ext_proc (recorded, not judged)

Saturated: 6,373 requests a second over both legs. The levels run at
1,593 a second.

| Clients | Envoy alone p50 / p99 (µs) | ext_proc p50 / p99 (µs) | Added p99 per attempt (µs) |
|---|---|---|---|
| 1 | 972 / 1,518 | 1,462 / 2,172 | 654, 827, 864 |
| 8 | 1,387 / 3,434 | 2,025 / 4,779 | 1,345, 1,248, 1,465 |
| 32 | 1,329 / 3,229 | 1,857 / 4,210 | 981, 1,361, 1,045 |
| 128 | 1,372 / 3,402 | 1,906 / 4,633 | 1,231, 1,106, 1,284 |

ext_proc costs a gRPC round trip to a separate process on every request,
which shows as about 0.5 ms more at p50 and 0.65 to 1.5 ms more at p99.
On the three-leg benchmark it adds 483 µs p50 and 752 µs p99. That is why
the module is the default backend and ext_proc the fallback.
