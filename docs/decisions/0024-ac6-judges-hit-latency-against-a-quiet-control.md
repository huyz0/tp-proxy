# 0024. P07-AC6 judges hit latency during a resolve storm against a quiet run of the same loop

Status: Accepted
Date: 2026-11-24
Plan task: P07.7 in [P07](../plan/phases/P07-filter-and-module-routing.md). Says how the 2 ms in P07-AC6 is measured; the number is unchanged.

## Context

P07-AC6 reads: with a 30 ms resolver and 100 new tenants on a one-worker
Envoy, cached-tenant requests interleaved with them complete in under 2 ms
each. What it is there to catch is a resolve that holds the worker. Such a
resolve adds its 30 ms to every request behind it.

The Docker tier measured what "each under 2 ms" means as wall time from the
test client:

- With nothing else running, a hit's round trip through the Docker port
  proxy and the mock has a p50 of 0.8 to 1.2 ms and a worst case that reached
  5.5 ms in one of six runs. The host has four CPUs, which Envoy, the port
  proxy, the mock, the resolver and the client all share.
- When 100 requests arrive at once, a hit waits 12 to 17 ms behind their
  decoding on the one worker. It waits the same whether those requests are
  hits or misses, so this is queueing at arrival and not a blocked worker.

So an absolute 2 ms worst case fails on host noise with no resolve in
flight. It would pass or fail on something the module does not control.

## Decision

`p07_ac6_a_slow_resolve_never_blocks_the_worker` does the following:

- It opens the cold client's 100 connections first, so the measurement
  does not include TCP handshakes.
- It runs the hot loop for 100 ms with nothing else running. This is the
  quiet control.
- It sends the 100 cold tenants one each millisecond. Each is held 30 ms
  by the resolver, so about 30 resolves are in flight at any moment. While
  they are in flight it runs the same hot loop for another 100 ms. Both
  loops run on a thread and runtime of their own.
- It passes when:
  - the storm's p50 and p90 are each under the quiet run's plus 2 ms;
  - no storm hit reaches 15 ms, which is half of one held resolve;
  - at least 20 hits ran;
  - every cold tenant was routed and took at least the resolver's 30 ms.

## Consequences

- The 2 ms in P07-AC6 now means added time, measured against a control
  taken in the same run on the same host.
- The worst-case bound is set by what a blocked worker would cost and not by
  host noise. A resolve that held the worker for its 30 ms fails the test.
- On six consecutive runs the storm's p50 was 0.92 to 1.14 ms, against
  0.82 to 1.16 ms quiet. The worst storm hit was 1.6 to 5.3 ms.

## Alternatives rejected

- **An absolute 2 ms worst case.** The quiet loop alone exceeds it.
- **Sending all 100 cold requests at once.** That measures arrival
  queueing, which is the same for hits and misses.
- **Measuring inside Envoy.** Envoy's request-time stats have millisecond
  buckets and include the upstream leg, so they could not show a 2 ms
  difference any better.
