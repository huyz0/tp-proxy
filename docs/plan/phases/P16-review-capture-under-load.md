# P16: Review fixes, capture under load

**Goal.** Close the capture findings of the end-to-end review of
2026-11-26: capture applies backpressure instead of dropping records, a
bridge restart loses nothing it admitted, and one slow or large write
never holds other writes' responses or admissions.

**Depends on.** P14. **Unblocks.** the later review-fix phases.

Group 2 of the review fixes Huy asked for on 2026-11-26. The review
report is the Claude Doc "tp-proxy end-to-end review"; its IDs (H2, H3,
H4, H5, M4, M5) are quoted in the tasks.

## Scope

- A spool near its size limit refuses new capture streams at the
  headers, so the filter answers 503 before turbopuffer sees the write
  (H2).
- An outcome and an ack belong to the stream that carried them, not to
  whatever has the same `x-request-id` (M4).
- A record is spooled and acknowledged once its own body and outcome are
  complete, not behind earlier writes to its namespace (H4).
- On SIGTERM the bridge stops admitting, waits for the streams it
  admitted, then flushes Kafka (H3).
- The per-worker capture budget charges each write at most one stream
  window, so a large or slow write no longer blocks every other captured
  write on its worker (H5).
- The filter bounds its wait for the bridge after admission (M5).

Out: everything else in the review, which later phases take.

## Tasks

See [the spec's tasks](../../specs/P16-review-capture-under-load/tasks.md).

## Acceptance criteria

See [the spec](../../specs/P16-review-capture-under-load/spec.md).

## Gate

`cargo xtask gate P16`: `ci` passes, the filter and bridge coverage
floors hold, criteria traced, the capture tier passes and a captured
write stays within the capture latency budget.
