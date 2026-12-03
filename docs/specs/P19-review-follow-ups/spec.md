# P19 spec: review follow-ups

## Problem

From the review of 2026-11-26, after P18:

1. **M12.** Pass-through (ADR 0030) and `capture_lost` were tested only
   against fakes, never through Envoy.
2. **M7.** Each cache hit takes several atomic read-modify-writes on memory
   every worker shares; contention on one hot tenant across cores was never
   measured.
3. **M10.** The soak ran before capture streams (P13); the capacity tier is
   in no gate; `CACHE_MISS_ADDED_P50_US` is defined and never judged.

## Design

- **Tests.** The read tier gets a pass-through test (the stack's `Tuning`
  gains `filter`, fields merged into the filter config); the capture tier
  gets a lost capture, made deterministic with a bridge whose
  `max_body_bytes` is below the write.
- **Contention.** A `tpx-bench` bench, `contention`, times hits from 1 to
  N threads: all on one tenant, each on its own, and a control with a
  cache per thread. Wall clock on a shared host, so recorded in
  `docs/product/perf/contention.md`, not gated.
- **Miss.** The three-leg test adds a `miss` leg, a new tenant every
  request. `Check::CacheMiss` judges miss p50 minus Envoy p50 against
  500 µs; the mock resolver's own round trip is inside it, the stricter
  reading of "resolver latency plus 0.5 ms".
- **Soak and capacity.** The soak runs with capture on both backends
  (ext_proc captures since P17). The P19 gate runs the perf, capacity and
  scale tiers and judges what they record.

## Acceptance criteria

- **P19-AC3** Given the P19 gate, then it runs the perf, capacity and
  scale tiers before it judges the miss leg, the sweep, the storm and
  the soak; and a miss leg over its budget fails the gate.
