# Concurrency sweep

P12-AC1: the cache-hit latency the brain adds over Envoy alone, at 1, 8,
32 and 128 concurrent clients. Measured by the `scale` tier
(`p12_ac1_the_concurrency_sweep_is_recorded`, records
`target/perf/sweep.json` and `sweep-extproc.json`) and judged by
`cargo xtask gate P12` against `CACHE_HIT_ADDED_P99_US` (1 ms) and
`TAIL_AMPLIFICATION_MAX` (5). [ADR 0029](../../decisions/0029-the-sweep-is-judged-below-saturation-and-the-soak-by-its-record.md)
says how: below saturation, request-interleaved, best of three attempts per
level.

The numbers here are from the P12 gate run that passed on 2026-11-25, on the shared
4-vCPU sandbox with Envoy on one worker. [capacity.md](capacity.md) has
the throughput on pinned CPUs.

## How it runs

First 128 clients query back to back, alternating request by request
between Envoy alone and the brain on a cache hit, which gives both legs'
saturated throughput. Then at each level `c` clients share a quarter of
that rate, paced and staggered, three 10-second attempts a level.

## Module (the judged backend)

Saturated: 8,863 requests a second over both legs, with the two legs' p50
13.9 ms and p99 26.2 to 26.5 ms, the same within 0.3 ms: at saturation, the
queue is what is measured. The levels then run at 2,216 a second.

| Clients | Envoy alone p50 / p99 (µs) | Module p50 / p99 (µs) | Added p99 per attempt (µs) | Tail amplification per attempt |
|---|---|---|---|---|
| 1 | 1,039 / 1,667 | 1,111 / 1,716 | 49, 149, 96 | 1.54, 1.80, 1.65 |
| 8 | 1,362 / 3,014 | 1,404 / 3,085 | 71, 0, 317 | 2.20, 2.28, 2.58 |
| 32 | 1,412 / 3,635 | 1,421 / 3,653 | 18, 33, 0 | 2.57, 4.04, 4.20 |
| 128 | 1,429 / 3,465 | 1,450 / 3,555 | 90, 410, 0 | 2.45, 3.87, 3.18 |

The p50 and p99 columns are the first attempt. Each attempt holds 4,280 to
11,078 requests a leg. The best attempt at every level adds at most 49 µs
to p99 against a 1 ms budget, and the worst attempt anywhere adds 410 µs.
Tail amplification stays at or under 4.2 against a budget of 5. The spread
between attempts at one level (0 to 410 µs at 128 clients) is the shared
sandbox, which is why the gate takes the best of three. A 0 means the
module's p99 was at or under Envoy alone's in that attempt.

The latencies themselves, about 1.0 to 1.4 ms p50 for Envoy alone, are
the sandbox's: the load generator, Docker's bridge and the mock all share
four vCPUs with Envoy. What the sweep measures is the difference between
the legs. On the three-leg benchmark the module adds 30 µs p50 and 55 µs
p99 to a cache hit.

## ext_proc (recorded, not judged)

Saturated: 7,443 requests a second over both legs. The levels run at
1,861 a second.

| Clients | Envoy alone p50 / p99 (µs) | ext_proc p50 / p99 (µs) | Added p99 per attempt (µs) |
|---|---|---|---|
| 1 | 920 / 1,403 | 1,360 / 1,978 | 575, 572, 605 |
| 8 | 1,197 / 2,895 | 1,739 / 4,126 | 1,231, 1,343, 1,235 |
| 32 | 1,199 / 3,486 | 1,611 / 4,507 | 1,021, 1,278, 1,957 |
| 128 | 1,289 / 3,381 | 1,758 / 4,554 | 1,173, 2,304, 967 |

ext_proc costs a gRPC round trip to a separate process on every request,
which shows as about 0.4 to 0.5 ms more at p50 and 0.6 to 2.3 ms more at
p99.
On the three-leg benchmark it adds 483 µs p50 and 752 µs p99. That is why
the module is the default backend and ext_proc the fallback.
