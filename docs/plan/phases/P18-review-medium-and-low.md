# P18: Review fixes, the medium and low findings

**Goal.** Close the medium and low findings of the end-to-end review of
2026-11-26 that P14, P16 and P17 left, and bring the docs up to date with
capture streams.

**Depends on.** P17. **Unblocks.** nothing; the last review-fix phase.

Group 4 of the review fixes Huy asked for on 2026-11-26. The review
report is the Claude Doc "tp-proxy end-to-end review"; its IDs (M3, M6 to
M18, L1 to L13) are quoted in the tasks. M1 and M2 were fixed in P14, M4
and M5 in P16. On 2026-11-26 Huy chose, on a decision card, a finite
turbopuffer route timeout, `Retry-After` on every 503, and an access log
that ships off by default.

## Scope

- Response mapping and protocol edges: `branching.parent` (M9), a route
  timeout (M6), `Retry-After` (L12), the bridge's body limit (M11), inline
  callbacks during a stream's start (M17).
- Diagnostics: an opt-in access log, resolver outcomes by gRPC code, and
  a distinct reason for each grant error (M13).
- Deploy hygiene: the admin API on localhost (M15), one Envoy version
  with a drift check (M16), `--help` on every binary (L13).
- Hot path and tests: the captured chunk copy (L1), the cache's
  contention measured (M7), the review's tests kept (L8, L9).
- Docs: one pass over capture, operations, ADR status, perf evidence,
  sizing, upgrade order and the client error reference (M3, M8, M10,
  M14, M18, L3 to L6, L10 to L12).

Out: the v0.1.0 tag and the real-turbopuffer smoke suite (L4), which
wait on Huy.

## Tasks

See [the spec's tasks](../../specs/P18-review-medium-and-low/tasks.md).

## Acceptance criteria

See [the spec](../../specs/P18-review-medium-and-low/spec.md).

## Gate

`cargo xtask gate P18`: `ci` passes, the changed crates hold their
coverage floors, criteria traced, and the read, write, isolation and
capture tiers pass on both backends.
