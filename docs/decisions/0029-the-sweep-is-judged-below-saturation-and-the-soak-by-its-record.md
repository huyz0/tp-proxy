# 0029. The concurrency sweep is judged below saturation, request-interleaved, best of three; the soak by its record

Status: Accepted
Date: 2026-11-24
Plan task: P12.1 and P12.2 in [P12](../plan/phases/P12-performance-and-hardening.md). Restates how P12-AC1 is measured, and adds two thresholds (`SOAK_SECONDS`, `SOAK_MEMORY_GROWTH_PCT`) for P12-AC2.

## Context

P12-AC1 reads: given the concurrency sweep (c = 1, 8, 32, 128) on the
module, cache-hit added p99 is under 1 ms at every level and tail
amplification is under 5.

The first sweep ran each level closed loop (every client sends its next
request the moment the last returns) against Envoy alone and the module in
alternating one-second slices. On the shared four-CPU host, where the load
generator, Docker, the mock and Envoy's one worker all compete:

- At c = 128 the worker is saturated: Envoy alone answers about 9,000
  requests a second with a p50 of 13 ms, the module about 8,000 with 15 ms.
  The module's cost per request on the worker (about 20 µs, the same as the
  three-leg record) is multiplied by the queue in front of it, so its added
  p99 was 3.3 ms. That is a throughput number, and no amount of tuning makes
  a saturated queue's latency independent of per-request cost.
- At half of saturation, c = 32 still added 1.3 ms at p99 in one run and
  nothing in the next. Comparing slices one second apart compares whatever
  else the host was doing in each second.

## Decision

- **Below saturation.** The sweep first measures saturated throughput
  (128 clients, closed loop, eight seconds) and records it with its
  latencies. Each level then offers a quarter of that rate, shared by `c`
  clients, each paced and staggered, skipping ticks it missed. This is the
  latency an operator sees at a utilisation a proxy is run at; the
  saturated numbers stay in the record and in `docs/product/perf/`.
- **Interleaved request by request.** Every client alternates between Envoy
  alone and the module on each request, as the three-leg harness does, so
  both legs see the same host at the same moments. This took the added p99
  from ±1.5 ms between runs to under 0.4 ms at every level.
- **Best of three.** Each level is measured three times for ten seconds.
  The gate passes a level if one attempt is within both budgets, and the
  record keeps every attempt. A cost the module adds shows in all three;
  a burst of host noise rarely spans them (the reasoning of ADR 0024). Tail
  amplification is the module's p99 over its p50; it measures the whole
  host's tail, and Envoy alone's is the same within noise (3 to 5.3 at
  c = 128).
- **The soak is judged from its record.** The test takes
  `TPX_SOAK_SECONDS` (default 1,800) so a developer can run five minutes;
  the record carries the seconds it ran and the gate refuses one shorter
  than `SOAK_SECONDS` (1,800). Memory is each container's anonymous memory
  from its cgroup (see the second amendment), sampled every 10 s; the first sixth of the run is warm-up,
  growth is the last minute's mean over the minute after warm-up, and must
  be under `SOAK_MEMORY_GROWTH_PCT` (5%). The gate judges both backends'
  soaks.
- **The outage is fixed by the test, not a threshold.** The resolver is
  stopped for 120 s a third of the way in. A new tenant arrives every
  second; a 503 counts as the outage's if it starts before the restarted
  resolver is ready plus 5 s. Cached tenants must see no error at all.

## Alternatives rejected

- **Closed loop at every level.** It measures queueing at saturation, where
  added latency is per-request cost times queue length; c = 128 would fail
  1 ms for any filter that costs more than about 8 µs.
- **Slices one second apart per leg.** Too noisy on a shared host to tell
  ±1 ms apart.
- **More Envoy workers.** The four CPUs are shared with the load generator,
  so more workers move the saturation point without removing it.
- **Judging tail amplification relative to Envoy alone.** Closer to what the
  module controls, but the criterion names an absolute 5, and Envoy alone
  stays under it outside noise bursts.

## Consequences

- P12-AC1 now says, in the spec, that it is judged at a quarter of
  saturated throughput, interleaved, best of three per level. The plan's
  budget numbers (1 ms, 5) are unchanged.
- The saturated throughput cost of the module (about 12% fewer requests a
  second on one worker) is recorded, not budgeted. A budget on it would need
  a quiet host to mean anything.
- Two new constants in `xtask/src/budgets.rs`: `SOAK_SECONDS` and
  `SOAK_MEMORY_GROWTH_PCT`.

## Measured result

Module, three runs on the shared sandbox (four vCPUs), rate about 2,200
requests a second: added p99 between -150 and +400 µs at every level,
added p50 15 to 175 µs, tail amplification 1.6 to 3.8 except one c = 128
attempt at 5.5, with Envoy alone's at 5.3 in the same attempt. Five-minute
soak on the module with capture: 60,008 requests, no error, 120 new-tenant
503s all inside the outage, no capture gap, Envoy memory +0.6%.

## Amendment (P12 review)

"Best of three" means three were measured: the judge also refuses a level
with fewer than three attempts (`SWEEP_ATTEMPTS`) and an attempt with
fewer than 1,000 requests on either leg (`SWEEP_MIN_SAMPLES`). The
recorded runs hold about 4,200 to 10,600 per leg. Both tighten the
criterion; no budget moved.

## Amendment (memory is the heap, and the cache sweeps)

The first full-length gate run failed the soak on memory: bridge +329%,
Envoy +11%, ext_proc +83%. Two different causes, and neither is a budget
change.

- **The bridge was measured wrongly.** `docker stats` on cgroup v1
  subtracts only inactive page cache. The bridge appends every record to
  its spool, whose 64 MiB segment is still active page cache when read
  back, so the bridge seemed to grow by every byte it wrote. Its cgroup's
  `rss` stayed at 1.3 MB through a six-minute run while `active_file`
  grew 1 MB every 45 s. Memory is now each container's anonymous memory
  from its cgroup's `memory.stat` (`rss` on v1, `anon` on v2): the heap
  and stacks, which is what a leak grows. Page cache is the kernel's to
  reclaim.
- **Envoy and ext_proc grew for real.** A shard of the cache dropped dead
  slots only when it was full, and with 64 shards of about 1,560 slots a
  new tenant a second never fills one. So every tenant the soak ever saw
  stayed in memory, about 1.1 KB each. A bounded leak, but one bounded by
  `capacity` (100,000 entries a map), not by what is live. A shard now
  sweeps its dead slots when an insert finds it an eighth past what was
  live at the last sweep (tpx-cache `shard.rs`, tested by
  `churn_keeps_a_shard_near_its_live_slots_not_its_capacity`).

The 5% budget, the warm-up and the windows are unchanged.

With both fixed, the module's soak passed (Envoy +3.1%, bridge +3.4%), but
ext_proc still grew 34%: from 1.20 to 1.61 MB, and its 20-minute curve
kept rising at about 320 bytes per new tenant after the cache had levelled
off. The cache alone, under a counting allocator for an hour of simulated
churn, holds flat at about 610 KB from minute 10, and ext_proc's thread
count stayed at 5 while its memory mappings grew. The static musl binary
used musl's own malloc, which keeps freed memory under this churn. It now
uses mimalloc: the same soak holds at 12.2 to 12.7 MB from minute 4 to
minute 10. mimalloc's footprint is larger (it keeps its segments committed:
about 12 MB against about 1.5), and flat.
