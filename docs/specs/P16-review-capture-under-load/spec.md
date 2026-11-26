# P16 spec: review fixes, capture under load

## Problem

The review of 2026-11-26 found:

1. **H2.** Admission checked only the join's capacity. With the spool
   full (Kafka down for longer than `spool_max_bytes` lasts), every
   write was admitted and applied, then its capture was dropped and the
   client still got its 2xx. ADR 0031 promises backpressure instead.
2. **M4.** Outcomes and acks were matched by `x-request-id`, a leftover
   of the access-log join (ADR 0011). Two streams with one id, or a
   retry racing its aborted first attempt, sent a successful write to the
   dead-letter topic.
3. **H4.** A record left the join only from the head of its namespace's
   queue, ordered by start. Since ADR 0031 every captured 2xx waits for
   its record, so a write's response waited for every earlier-started
   write to its namespace, up to 10 s, and was then counted as lost.
4. **H3.** On SIGTERM the bridge dropped its runtime at once, cancelling
   every admitted stream: the writes were applied and their captures
   lost.
5. **H5.** The per-worker budget charged a write's whole claimed
   `content-length` at admission and queued everything behind it, so one
   large or slow upload made every captured write on that worker, of
   every tenant, wait and fail with 503.
6. **M5.** Once admitted, nothing in the filter bounded the wait for the
   bridge, so a bridge that stopped reading held clients for up to the
   glue's one-hour stream timeout.

## Design

- **Room in the spool.** The builder publishes the spool's level in an
  atomic after every append and checkpoint. A capture stream is refused
  with 503 (`spool_full`) at its headers while the spool is within a
  margin of `spool_max_bytes`: `max_pending_bytes`, or a quarter of the
  spool when that is smaller. One atomic read at admission.
- **By stream.** The stream sends its outcome with its `MirrorId`, and
  the builder settles acks by `MirrorId`. The join's request-id index,
  duplicate dead-letter and orphans go; `x-request-id` stays a record
  header for consumers to dedupe.
- **Completion order.** Each entry is decided on its own when its body
  and outcome are in (or it aborts or times out). Writes that follow one
  another stay in order; concurrent writes to one namespace reach the
  spool as they finish, as turbopuffer itself orders them. The Kafka key
  is still the physical namespace. ADR 0035 records this.
- **Drain.** On SIGTERM the bridge stops accepting, sends GOAWAY on
  open connections, waits until every admitted stream has its answer or
  the stream ack timeout plus a second passes, then flushes Kafka. No new
  setting: a stream answers within its ack timeout anyway.
- **A window at most.** A write is charged its `content-length` capped at
  `stream_window_bytes` (a window without a length), and nothing more as
  it sends: the window already bounds what it has sent and unread, and
  the charge bounds what the bridge holds for it. The review's other
  suggestion, letting small waiters past a large one, is not needed once
  no charge is over a window.
- **Ack deadline.** `capture.ack_timeout_ms` (15 s, above the bridge's
  own 10 s ack timeout) bounds each wait on the bridge after admission:
  for a read report while the body is held, for the ack while a 2xx is
  held. Each report starts it again; waiting on turbopuffer does not
  count. On expiry the filter resets the stream and handles it as a
  reset: a held 2xx goes on counted `capture_lost`, a body not all
  upstream is refused with 503. The SDK's one-hour stream timeout stays as
  the outer bound.

## Acceptance criteria

Each criterion is declared, in the bold form `cargo xtask trace` reads,
in the commit that adds its test.

- **P16-AC1** Given a spool within its margin of `spool_max_bytes`,
  when a capture stream arrives, then it is refused with 503 at its
  headers, every stream admitted before is still spooled, and streams
  are taken again once Kafka drains the spool.
- **P16-AC2** Given two capture streams that share an `x-request-id` (a
  retry whose first attempt broke off, or two concurrent writes), when
  each completes, then each is decided by its own outcome and acked on its
  own stream, and neither is dead-lettered for the shared id; each record
  carries its own `record-id`, which `tpx-apply` and `tpx-replay`
  deduplicate by, so both writes are applied.
- **P16-AC3** Given an earlier write to a namespace still streaming its
  body, or one that will never send an outcome, when another write to
  that namespace completes, then it is spooled and acked at once; writes
  that follow one another keep their order.
- **P16-AC4** Given a capture stream admitted and still streaming, when
  the bridge is told to stop, then it takes no new connection or stream,
  the admitted stream still ends `spooled`, and only then does the bridge
  stop; one that never finishes is given up after the drain timeout.
- **P16-AC5** Given a captured write far larger than its worker's budget,
  admitted and still sending, when another tenant's small write arrives on
  that worker, then it is admitted at once.
- **P16-AC6** Given an admitted write and a bridge that stops answering
  without closing its stream, when `ack_timeout_ms` passes with no read
  report while the body is held, or no acknowledgement while the 2xx is
  held, then the capture is given up: the 2xx goes on counted
  `capture_lost`, or the body is refused upstream with 503. A bridge
  heard from in time, or a slow upstream, is not given up.
