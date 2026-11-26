# 0031. Captured writes wait for the bridge

Status: Accepted
Date: 2026-11-25
Plan task: P13.1 in [P13](../plan/phases/P13-capture-backpressure.md). Supersedes the mirror half of [ADR 0011](0011-capture-uses-mirroring-and-an-outcome-join.md); the bridge, its spool, the record and the claim check stay. Delivers [ADR 0028](0028-durability-level-2-and-record-encryption-wait.md)'s level 2 for every captured write: `spooled` means the record is in the spool and fsynced with its batch.

## Context

ADR 0011 made capture fire-and-forget: Envoy mirrors each captured request
to the bridge and never waits, so capture adds no write latency (R2). P12's
capacity tier showed the cost. Under saturated 2 MiB captured writes on the
2-CPU split, the bridge published about 200 MiB/s against about 650 MiB/s
offered. Envoy put no buffer limit on a mirror, so it held the backlog in
its HTTP/2 send buffer to the bridge until its heap reached 2 GB. Past its
1,024 mirrors in flight, Envoy drops mirrors, and each drop is a write
turbopuffer applied that replay will never see.

A cap on mirrors in flight (PR #23, closed) bounded Envoy at 81 MiB, and
dropped 66 to 75% of those writes' captures, counted. Capture exists for
replay and replication. Huy chose on 2026-11-25 that a captured write
should wait for the bridge instead. He also chose that when the bridge is
unreachable, a write waits a few seconds and is then refused.

## Decision

The module filter captures each request itself, on a stream to the
bridge, and the client's answer waits for it.

- **Admission.** For a captured route, the filter opens a stream to the
  bridge cluster (`start_http_stream`) with the identity headers the
  mirror carried. It forwards the request upstream only after the bridge
  has answered the stream's headers. Until then the request waits, and it
  retries a refused or reset stream. After `admit_timeout_ms` (5 s by
  default) it answers `503 capture_unavailable`, and turbopuffer has seen
  nothing.
- **Body.** Every body byte forwarded upstream is sent on the stream too,
  in order.
- **Outcome.** The upstream's status goes to the bridge as the stream's
  trailers. For a 2xx, the response headers wait for the bridge's
  acknowledgement, which it sends once the record is in its spool. Any
  other status is released at once, and the bridge publishes nothing.
- **Window.** Envoy buffers whatever is sent on a side stream without
  bound, so a large body would be held whole (P13.2). The bridge reports
  the bytes it has read in its response body, and the filter holds the
  client's body while more than `stream_window_bytes` (4 MiB) is unread.
- **Budget.** Each worker admits captured requests while the body bytes
  of those not yet acknowledged fit `max_unacked_bytes` (64 MiB by
  default): the `content-length`, or for a request without one, a window
  up front and each byte sent past it. (Since P16 a request is charged its
  `content-length` capped at `stream_window_bytes`, or a window without
  one, and nothing more as it sends: no more of it is ever sent and
  unread, and one large or slow write no longer takes the whole budget.)
  A request that does not fit waits at its headers, in arrival order. A
  request larger than the budget is admitted alone. The accounting is per
  worker, with no lock or atomic, as the filter's pools are.
- **Bridge.** A capture stream is answered at once with headers, read as
  a mirror was, and joined with the outcome in its own trailers. The
  access-log join and the plain mirror are gone (P13.9).

- **The SDK glue's one `unsafe`.** The SDK marks its side-stream calls
  (`send_http_stream_data`, `send_http_stream_trailers`,
  `reset_http_stream`) unsafe because they take a raw handle. Envoy v1.37.0
  looks each handle up in the filter's map of open streams and ignores one
  it does not hold, so a stale handle is harmless. `tpx-module-sdk` turns
  `unsafe_code` from forbid to deny, and `src/stream.rs` alone allows it,
  wrapping the three calls (docs/standards/rust.md asks for an ADR for that
  exception: this is it). The larger hazard is re-entrancy, not the handle:
  Envoy runs a stream's reset callback inline, inside `reset_http_stream`
  and inside a `start_http_stream` that fails as it starts, so the SDK
  calls the filter again while the outer call still holds it. The module
  marks its own starts and resets in a per-worker flag, and the inner
  reset callback returns before touching the filter; a start that was
  reset inline counts as refused and is retried. (P18, M17 of the review:
  a stream the router answers locally as it starts also runs its headers,
  data and complete callbacks inline; every stream callback is swallowed
  the same way, and that start too is a refusal.) The SDK still forms a
  second `&mut` to the filter for that inner call, which only an SDK
  change can remove; the module makes it touch nothing.

## Consequences

- **No capture is dropped for being slow.** When the bridge falls behind,
  the budget fills and writes wait, so writes run at the bridge's pace.
  That is the point, and it is also the cost: a slow bridge, or a slow
  claim-check store behind it, now slows every captured write.
- **Capture adds latency to every captured write.** There are two local
  round trips: the stream's headers before the request goes upstream, and
  the acknowledgement after the response. ADR 0011's "no added latency" no
  longer holds. P09-AC7 keeps judging capture's added p50 against
  `CAPTURE_ADDED_P50_US`, raised from 200 to 2,000 µs by the measurement
  below.
- **Envoy's memory is bounded by the budget.** It holds at most
  `workers × (max_unacked_bytes + stream_window_bytes)`, plus connection
  buffers. In the P13.2 spike, a 97 MiB write to a slow bridge held 13 MiB
  with the window and 108 MiB without.
- **The bridge is in the write path.** When it is down, captured writes
  fail with 503 after the admission timeout, and nothing uncaptured is
  applied. A restart within the timeout only slows writes. (A stop drains
  the streams already admitted before it exits, since P16.)
- **One loss remains.** If the bridge fails after turbopuffer has applied
  the write, the client still gets turbopuffer's answer, because the write
  cannot be undone. The filter counts it as `capture_lost`.
- **Order is simpler.** A client's next write starts after the previous
  one's record is spooled, so sequential writes are ordered whatever
  connection their streams use. (Since [ADR 0035](0035-capture-records-leave-in-completion-order.md)
  that is the only order kept: concurrent writes leave as they complete,
  so none waits for another.)

## Measured (P13.8)

On the shared 4-vCPU Docker host, P09-AC7 (1,000 paired 1 KiB writes, one
client) measured capture's added p50 at 1,418, 1,461 and 1,517 µs over
three runs: about 2.6 ms with capture against 1.2 ms without. The bridge
timed its own half: from the upstream's status arriving to the `spooled`
ack, 704 µs at p50, of which the spool's append and `fdatasync` on the
Docker volume were 577 µs. Acknowledging without waiting for the spool,
as an experiment, gave 744 µs. So the added p50 is about half the fsync
that makes "spooled" mean durable, and half the two round trips through
Envoy's side stream and the bridge's tasks.

The spike's 218 to 230 µs had neither the join nor the spool behind it.
`TCP_NODELAY` on the bridge's capture listener removed a 40 ms Nagle stall
before these numbers were taken. Checkpointing the watermark at most every
100 ms, to keep its fsyncs from holding the spool lock, was tried and
dropped: it changed nothing measurable.

`CAPTURE_ADDED_P50_US` is 2,000 µs: the measured value with room for this
host's run-to-run spread. Faster disks lower it directly. What remains to
try, each its own change: an fsync policy that trades a host crash's last
batch for the fsync (a killed bridge loses nothing without it), a spool
thread in place of `spawn_blocking`, and fewer hops between the join and
the builder.

P13-AC1 (the capacity tier, 8 clients of 2.1 MiB writes, the bridge held
to 0.1 CPU): writes fell from 146.6 to 10.5 a second, none was refused,
all 209 answered were published, the bridge counted no drop or gap, and
Envoy's heap peaked at 25 MiB against a bound of 192 MiB.

## Alternatives rejected

**Cap Envoy's mirrors and drop past the cap.** Bounded memory, no added
latency. Rejected because capture loss under overload is what replay
cannot tolerate (PR #23).

**A larger mirror cap.** Absorbs a burst of a few seconds in memory, and
still drops under sustained overload.

**Spill mirrors to disk in the bridge.** No loss until the disk fills, no
added latency. Rejected for now because loss stays possible and a slow
disk brings the same growth back into Envoy. It could still be added
behind the budget, to raise the bridge's pace.

**Pause the mirror on a watermark.** Envoy applies no buffer limit to a
mirror stream and gives no way to hold the client on it.
