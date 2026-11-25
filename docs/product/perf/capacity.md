# Capacity

How many requests a second the proxy serves on a given number of CPUs, and
how write latency grows with the body, from one row to bulk upserts of
50,000. Measured by the `capacity` Docker tier (`cargo xtask e2e capacity`,
crates/tpx-testkit/tests/capacity.rs) on 2026-11-25, on the module backend.
No gate judges these numbers. They answer "how big a box", and they give a
baseline to compare later changes against.

The write tables were measured before the scan speedup; [After the scan
speedup](#after-the-scan-speedup) has the curve since.

## How it is measured

- **Envoy runs alone on its CPUs.** `TPX_CAPACITY_ENVOY_CPUS` (pinned with
  `--cpuset-cpus`, one worker per CPU). The load generator (this test,
  built in release), the mock and the resolver run on
  `TPX_CAPACITY_OTHER_CPUS`. The host has only 4 vCPUs, so a 4-CPU Envoy
  cannot have the load kept off its CPUs. The 4-CPU figures below come
  from the 1-CPU and 2-CPU runs, which scale linearly, and a third run
  shares all 4 CPUs between everything as a lower bound.
- **The upstream is a sink.** The mock in `MOCK_SINK=1` mode reads each
  body and answers at once, so what is measured is the proxy.
- **Envoy's own CPU time comes from its cgroup.** The CPU cost of a
  request does not depend on what generated it, so the ceiling on N CPUs
  is N divided by that cost. Where Envoy is saturated (busy on every CPU
  it has), the measured rate and the ceiling agree.
- **Every module request does the production work**: the tenant
  resolves from the cache, the namespace is rewritten, the credential is
  swapped, and writes get the tenant's CMEK `encryption` injected.
  Capture is off; it adds a capture stream per write, about 1.4 ms p50
  on this host ([ADR 0031](../../decisions/0031-captured-writes-wait-for-the-bridge.md)).
- **Three paths:**
  - mock: straight to the upstream, no Envoy;
  - envoy: Envoy alone, router only;
  - module: Envoy with the module.

  "Added" is the median per-round difference between the module and Envoy
  alone, with the rounds alternating their order on one client.
- **Bulk rows** are an id, a 128-dimension vector and three attributes:
  about 2 KiB of JSON a row.

The records are `target/perf/capacity-<n>cpu-{queries,writes}.json`.

## Queries: requests a second

A cache-hit query (`rank_by`, `top_k` 10), closed loop at 16, 64 and 256
clients, 10 s each after a 2 s warm-up. The numbers are the best of the
three client counts. Envoy was busy on every CPU it had in the 1-CPU and
2-CPU runs.

| Envoy CPUs | Module, req/s | Envoy alone, req/s | Module CPU per request | Envoy alone CPU per request |
|---|---|---|---|---|
| 1 (pinned) | 13,300 | 17,700 | 74 to 81 µs | 56 to 68 µs |
| 2 (pinned) | 25,300 | 31,500 | 77 to 84 µs | 61 to 72 µs |
| **4 (from the above)** | **about 50,000** | **about 63,000** | | |
| 4, shared with the load | 21,700 | 25,700 | 96 to 129 µs | 75 to 99 µs |

Going from 1 CPU to 2 gives 1.9 times the rate, which is what Envoy's
independent workers predict. The module costs 16 to 20 µs of CPU per
query over Envoy alone, so it serves about 80% of bare Envoy's rate. In
the shared run, Envoy got only about 2 of the 4 CPUs, because the load
generator and the mock took the rest. That run is a floor for a box that
also runs its clients, not a measure of the proxy.

At saturation the latency is queueing: on 2 CPUs with 64 clients, the
module answers in 2.5 ms p50 and 5.0 ms p99, against 1.9 and 4.0 ms for
Envoy alone. Unloaded, a query takes about 0.3 ms through the module.

## Writes: latency and requests a second by bulk size

Unloaded latency is one client. Saturated runs use 64 clients for 1 and
10 rows, 32 for 100, 16 for 1,000, 4 for 10,000 and 2 for 50,000. The
latency columns and the CPU figures come from the 2-CPU run.

| Rows | Body | Unloaded p50, mock / envoy / module (µs) | Module p99 (µs) | Added p50 (µs) | Module req/s, 1 CPU | Module req/s, 2 CPUs | CPU per request, module vs envoy (µs) | **4-CPU ceiling, module** | 4-CPU ceiling, Envoy alone |
|---|---|---|---|---|---|---|---|---|---|
| 1 | 2 KiB | 129 / 300 / 335 | 1,110 | 37 | 12,601 | 22,359 | 87 vs 62 | **46,000/s** (94 MiB/s) | 64,700/s |
| 10 | 20 KiB | 180 / 451 / 536 | 1,399 | 60 | 9,696 | 19,124 | 104 vs 72 | **38,600/s** (745 MiB/s) | 55,900/s |
| 100 | 197 KiB | 507 / 952 / 1,131 | 1,989 | 180 | 3,738 | 5,128 | 308 vs 211 | **13,000/s** (2.4 GiB/s) | 18,900/s |
| 1,000 | 1.9 MiB | 2,877 / 3,378 / 4,449 | 7,826 | 1,104 | 416 | 508 | 2,489 vs 1,524 | **1,600/s** (3.0 GiB/s) | 2,600/s |
| 10,000 | 19 MiB | 29,192 / 31,429 / 36,883 | 54,182 | 5,426 | 40 | 38 | 23,187 vs 17,496 | **173/s** (3.3 GiB/s) | 229/s |
| 50,000 | 97 MiB | 129,870 / 143,055 / 175,719 | 187,359 | 36,243 | 8 | 7 | 126,395 vs 85,033 | **32/s** (3.0 GiB/s) | 47/s |

No request failed in any run. The added p50 by size, on each run:

| Rows | 1 CPU | 2 CPUs | 4 CPUs, shared |
|---|---|---|---|
| 1 | 42 µs | 37 µs | 48 µs |
| 10 | 49 µs | 60 µs | 45 µs |
| 100 | 197 µs | 180 µs | 189 µs |
| 1,000 | 1.1 ms | 1.1 ms | 0.74 ms |
| 10,000 | 10.0 ms | 5.4 ms | 4.9 ms |
| 50,000 | 60 ms | 36 ms | 37 ms |

On one CPU, the kernel's network work for a large body shares the core
with the worker that scans it. With two or more CPUs, the large-body cost
settles at about 0.4 to 0.6 ms per MiB.

What the curve said before the scan speedup (the section after it has
the numbers since):

- **Up to about 10 rows (20 KiB), a write costs what a query does.** The
  added latency is tens of microseconds, and the rate is bounded by
  per-request work.
- **Above about 100 rows, cost is linear in bytes.** The module's JSON
  scan, which finds the namespace-valued fields and leaves the rest
  untouched, costs about 0.4 ms of CPU per MiB, about 2.4 GiB/s on one
  core. Envoy alone moving the same bytes costs about 0.85 ms per MiB.
  The scan sits in the request's path on one worker, so its cost shows
  up as added latency: about 0.4 to 0.6 ms per MiB (1.1 ms on a 2 MiB
  write, 36 ms on 97 MiB). The CMEK injection itself is constant: only
  the first chunk is copied.
- **On 4 CPUs, bulk writes top out at about 3 GiB/s through the proxy.**
  That is more than a 10 or 25 Gbit/s NIC carries (1.2 or 3.1 GB/s), so
  for bulk writes the network runs out before the CPUs do.
- **Most of a large write's time is the transfer, not the proxy.** At
  50,000 rows, the mock alone takes 130 ms, Envoy alone 143 ms, and the
  module 176 ms.

## What would move these numbers

- The ext_proc backend was not measured here. It costs a gRPC round trip
  per request and per body chunk (ADR 0029 and the P11 latency
  comparison), so expect it to do no better.

## After the scan speedup

The tables above were measured before this change. Afterwards, the scan
searches for the next quote or bracket 32 bytes at a time, in safe code
that the compiler turns into vector compares, once it is 32 bytes past
the last one (`crates/tpx-json/src/structural.rs`). The scan of a bulk
body, measured alone (`cargo run --release -p tpx-bench --example
body_cost <rows>`, the best of 16 KiB, 64 KiB and 1 MiB chunks, each the
best of five):

| Body | Scan before | Scan after |
|---|---|---|
| 1.9 MiB (1,000 rows) | 0.4 ms (0.19 ms/MiB) | 0.3 ms (0.14 ms/MiB) |
| 19 MiB (10,000 rows) | 5.5 ms (0.29 ms/MiB) | 2.6 ms (0.13 ms/MiB) |
| 97 MiB (50,000 rows) | 48.4 ms (0.50 ms/MiB) | 23.5 ms (0.24 ms/MiB) |

The 2-CPU capacity run again, on the same host, gives:

| Rows | Added p50 before / after | Module CPU per request over Envoy alone, before / after |
|---|---|---|
| 1 | 37 / 58 µs | 25 / 21 µs |
| 10 | 60 / 46 µs | 32 / 33 µs |
| 100 | 180 / 171 µs | 97 / 60 µs |
| 1,000 | 1.10 / 0.96 ms | 965 / 758 µs |
| 10,000 | 5.4 / 3.6 ms | 5.7 / 3.1 ms |
| 50,000 | 36 / 25 ms | 41 / 23 ms |

Up to 10 rows the block search barely runs, and the differences are the
shared host's: Envoy alone's own unloaded p50 moved by 30 to 90 µs between
the two runs. From 1,000 rows up, the scan is now about 0.24 ms of CPU per
MiB, about 4 GiB/s on one core, and the added latency about 0.2 to
0.5 ms per MiB. On 4 CPUs, the 50,000-row ceiling rises from about 32 to
about 36 writes a second, about 3.4 GiB/s.

Instruction counts (`cargo xtask bench`, deterministic) fall from 4,308 to
2,835 per KiB of vector rows, and on a 1 KiB write from 5,838 to 4,382. On
string-heavy rows, where the next quote is always close and the block
search never starts, they go from 12,051 to 12,010. The other cases move
by under 30 instructions, from the change in code layout.


## With capture on, under concurrent large writes

`mixed_load_with_capture_is_recorded` runs with the capture bridge on,
on the same 2-CPU split. For 20 s, 32 clients send cache-hit queries while
a few clients send captured bulk writes back to back. Envoy's heap is read
from its admin `/memory` and the bridge's from its cgroup, every 100 ms. The
record is `target/perf/capacity-2cpu-capture.json`.

Before and after the bridge started streaming large bodies to the
claim-check store (P12.10, ADR 0011's amendment):

| Writes | Query p99 | Write p99 | Writes/s | Bridge peak | Envoy heap peak | Writes lost |
|---|---|---|---|---|---|---|
| 2 MiB, 8 writers, before | 54.8 ms | 81.5 ms | 205 | 1,417 MiB | 1,916 MiB | 14 (overflow) |
| 2 MiB, 8 writers, after | 52.3 ms | 82.8 ms | 212 | 22 MiB | 1,945 MiB | 0 |
| 19 MiB, 4 writers, before | 28.5 ms | 448 ms | 15.6 | 223 MiB | 82 MiB | 0 |
| 19 MiB, 4 writers, after | 18.9 ms | 409 ms | 14.4 | 17 MiB | 77 MiB | 0 |
| 97 MiB, 2 writers, before | 13.0 ms | 1,627 ms | 2.0 | 266 MiB | 48 MiB | 0 |
| 97 MiB, 2 writers, after | 11.9 ms | 1,217 ms | 2.3 | 17 MiB | 46 MiB | 0 |

The bridge now holds at most about 22 MiB, whatever the body size. It
used to hold every body whole until its outcome arrived, and at 2 MiB times
200 writes a second that reached the 1 GiB pending bound and dropped 14
successful writes as gaps. Query and write latency and the write rate are
the same or better, within the noise of a shared host: the bridge's work
moved from one task to each mirror's own stream.

Envoy's heap is a separate problem, and this change does not touch it. At
2 MiB times 8 writers, the host is saturated: about 400 MiB/s of writes,
and as much again mirrored. Envoy's heap then grows to about 1.9 GB.
Without capture, the same Envoy streams a 256 MiB write in 1.2 MB of heap
(P08-AC6), so the growth is the mirror. Envoy holds mirrored data that the
bridge has not read yet, with no bound. Bounding it is a change to Envoy's
configuration for the bridge cluster, and is left for its own measured
change.

P13 replaced the mirror with a capture stream that the filter holds the
write on (ADR 0031), which bounds that heap. `p13_ac1_a_slow_bridge_slows_writes_and_loses_none`
sends 2.1 MiB writes from 8 clients to a bridge held to 0.1 CPU with
`docker update --cpus`, and writes `capacity-<n>cpu-slow-bridge.json`:

| Bridge | Writes/s | p50 | Refused | Published | Bridge drops and gaps | Envoy heap peak |
|---|---|---|---|---|---|---|
| unthrottled, 5 s | 146.6 | | | | | |
| 0.1 CPU, 20 s | 10.5 | 799 ms | 0 | 209 of 209 | 0 | 25 MiB (bound 192 MiB) |

The writes slow to the bridge's pace and none loses its capture.
