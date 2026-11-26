# 0035. Capture records leave in completion order

Status: Accepted
Date: 2026-11-26
Plan task: P16.4 in [P16](../plan/phases/P16-review-capture-under-load.md). Amends [ADR 0011](0011-capture-uses-mirroring-and-an-outcome-join.md) (records leave in the order their writes started) and [ADR 0031](0031-captured-writes-wait-for-the-bridge.md) ("order is simpler").

## Context

ADR 0011 queued each mirror in its physical namespace when its headers
arrived, and let a record leave only from the head of that queue, so
records for one namespace reached Kafka in the order their writes
started. Nobody waited on the join then, so the queue cost nothing.

ADR 0031 made every captured 2xx wait for its record to be spooled. Since
then the queue sits on the response path: a write's answer waits for
every earlier-started write to its namespace, its whole body upload and
turbopuffer's answer. The review of 2026-11-26 (H4) showed a small write
held behind a slow one for the full 10 s ack timeout and then counted as
`capture_lost`, though its record was published later.

Start order was never turbopuffer's order. Two concurrent writes to one
namespace are applied in whatever order turbopuffer applies them, which
the proxy cannot see. Start order only promised that a consumer saw them
in an order the proxy chose, not the one that happened.

## Decision

- **A record is decided when its own stream completes**: its body and
  its outcome are in, or it breaks off, or it times out. The join keeps no
  per-namespace queue.
- **Sequential writes keep their order.** A client's next write starts
  only after the previous one's record is spooled, so its record is
  spooled after it, on any connection. The exception is a write whose
  ack timed out (the filter's `ack_timeout_ms`, or the bridge's own,
  twice `join_timeout_ms`): its 2xx went on counted `capture_lost`, and if its
  record is spooled after all it can follow the client's next one.
- **Concurrent writes reach the spool as they complete.** The spool is
  one log and the sender queues it to Kafka in that order, keyed by the
  physical namespace, so a consumer sees one namespace's records in spool
  order.

Huy was asked on 2026-11-26 with a decision card and the recommended
option, completion order, went ahead while the card was open.

## Alternatives rejected

- **Keep start order and ack on spool.** Spool records as they complete,
  ack then, and impose start order only on the Kafka send. It takes the
  wait off the response, but Kafka still lags behind the slowest write in
  a namespace, the sender needs a reorder buffer bounded by the join
  timeout, and the order it restores is still not turbopuffer's.
- **Keep the queue and shorten the ack timeout.** A smaller wait is still
  a wait, and more writes would be miscounted as lost.

## Consequences

- One slow or large write no longer adds its latency to other writes in
  its namespace, and no longer makes them count as `capture_lost`.
- A consumer that needs the apply order of concurrent writes cannot get
  it from capture, as before; it can order by `captured-at` or by its own
  sequence in the body.
- The join's tick scans every pending stream instead of each namespace's
  head: O(pending) every 100 ms, against `max_pending` of 10,000 by
  default.
