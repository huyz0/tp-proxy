# P19: Review follow-ups

**Goal.** Measure and test what P18 left as follow-ups of the end-to-end
review of 2026-11-26: the cache under contention (M7), performance
evidence older than the code (M10), and paths tested only with fakes (M12).

**Depends on.** P18. **Unblocks.** nothing.

Group 5 of the review fixes; Huy said "go" on 2026-12-03.

## Scope

- Docker tests through real Envoy, on both backends, for a pass-through
  path and for a capture lost after turbopuffer applied the write (M12).
- The cache's hit cost with many threads on one tenant, measured and
  recorded, and the shared writes every hit makes taken off it (M7).
- The perf evidence again: a miss leg in the three-leg record judged
  against `CACHE_MISS_ADDED_P50_US`, the soak re-run with capture on on
  both backends, and the capacity tier in a gate (M10).

Out: P13's "a query's latency is unchanged by capture" through Envoy,
which the capacity tier's mixed load already records.

## Tasks

See [the spec's tasks](../../specs/P19-review-follow-ups/tasks.md).

## Acceptance criteria

See [the spec](../../specs/P19-review-follow-ups/spec.md).
