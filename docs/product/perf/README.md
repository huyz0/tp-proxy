# Performance results

Measured by the `scale` Docker tier (`cargo xtask e2e scale [--backend
extproc]`, P12) and the `perf` tier (P07, P11). The records are written to
`target/perf/` and judged by `cargo xtask gate P12` against
`xtask/src/budgets.rs`; ADR 0029 says how the sweep and soak are judged.

Every number here comes from the shared cloud sandbox: four vCPUs running
the load generator, Docker, the mock turbopuffer and Envoy's single worker
at once. A quiet host gives lower absolute numbers; what matters is the
difference between the legs, which share the host request by request.

## What is not yet measured again

The review of 2026-11-26 (M10) found these records older than the code:

- The soak ran before P13, with capture off; captured writes now stream to
  the bridge and wait for their record. The capture cost on the request
  path, about 1.4 ms p50, is measured by the `capture` tier and recorded in
  ADR 0031, against the 2 ms `CAPTURE_ADDED_P50_US`.
- The capacity tier runs by hand (`cargo xtask e2e scale`); no gate runs it.
- `CACHE_MISS_ADDED_P50_US` (500 µs over the resolver's own latency) is a
  budget that no tier judges yet.
- Cache contention on one hot tenant across many Envoy workers (M7) has not
  been measured; every number here is Envoy's single worker.

Each is a follow-up after P18, not a claim this page makes.

## Capacity

Requests a second on a given number of CPUs, and write latency from one
row to 50,000: see [capacity.md](capacity.md).

## Concurrency sweep

See [sweep.md](sweep.md).

## Soak and resolver outage

See [soak.md](soak.md).

## Cold-start storm

1,000 concurrent requests for one new tenant, the resolver holding the
resolve 500 ms: 1 resolver call, every request routed (404 from the mock,
which holds no such namespace). Budget: exactly 1.

## Capture on ext_proc

P09-AC7 on the ext_proc backend (P17, ADR 0037), 1,000 paired small
writes through the capturing listener and the one beside it without
capture, on the 4-vCPU Docker host, 2026-11-26: p50 2.99 ms captured and
1.66 ms not, 1.35 ms added, against the module's 1.4 to 1.5 ms (ADR
0031) and the 2 ms budget. The bridge's own wait (two round trips and the
spool's `fdatasync`) is most of it on both backends.
