# 0011. Capture uses Envoy request mirroring and the access log, joined in a bridge

Status: Accepted
Date: 2026-11-24
Plan decision: D11 in [00-requirements.md](../plan/00-requirements.md)

## Context

Mutating traffic must be captured to Kafka for replay (R6) without adding write latency (R2). Producing to Kafka from inside the module would block or buffer on the worker; envoy-osproxy's async write mode does exactly that, contradicting its own ADR-005. A write turbopuffer rejected must never be replayed.

## Decision

Envoy mirrors mutating routes to a capture bridge sidecar, and sends its gRPC access log to the same bridge. The bridge joins the mirrored request with its outcome by request id and publishes only 2xx outcomes. The Kafka key is the physical namespace. Bodies over the inline cap go to object storage with a claim-check header.

## Consequences

- Capture adds no latency to the client's write: mirroring is fire-and-forget in Envoy.
- The bridge holds unjoined mirrors until their outcome arrives, so it needs a spool and a timeout.
- A mirror can be lost if the bridge is down; capture is at-most-once per write unless the spool is durable, which P09 decides.

## Alternatives rejected

**Produce from the module.** One component fewer. Rejected because it puts a Kafka client on the worker and cannot know the outcome until the response, by which time it must buffer the body.

**Capture from turbopuffer's side.** No proxy involvement. Rejected because turbopuffer offers no change stream.

## Amendment (P12.10): large bodies stream to the store

The bridge used to read a mirrored body whole into memory before the join
decided what to do with it. A 100 MB write held 100 to 128 MB in the bridge
until its outcome arrived, and `max_pending_bytes` (1 GiB) was the only
bound on that across all writes.

A body now stays in memory only while it is within `inline_cap_bytes`.
From the frame that takes it over the cap, the mirror receiver streams it
to the claim-check store as a multipart upload. It uses 5 MiB parts with at
most two uploading at once, so one write holds about 15 MiB whatever its
size. A slow store slows the mirror's own stream, not the client's write.
The upload's name while in progress is
`<prefix><physical-ns>/partial/<hex request id>-<n>`. Once the whole body
is in and hashed, it is renamed to the content name `<prefix><physical-ns>/<sha256>`,
the same name as before, so a record is unchanged.

Because the outcome is not known while the body streams, a body that gets
no record is written and then deleted. This covers a failed write, an
aborted mirror, or a table overflow (`Emit::Discard`). If the store fails
mid-body, the mirror is dropped as `claim_failed`, which counts as a gap
when the write succeeded. An upload that is cut off (the bridge stops, or
Envoy resets the mirror) can leave a `partial/` object or an unfinished
multipart upload. On S3 or GCS, give the bucket a lifecycle rule that
expires `partial/` objects and aborts unfinished uploads after a day.

## Amendment (P12.14): Envoy holds few large mirrors at a time

When the bridge reads mirrors more slowly than writes arrive, Envoy queues
the mirrored bytes in its HTTP/2 send buffer to the bridge. Under saturated
2 MiB captured writes on the 2-CPU capacity split, that buffer
(`cluster.tpx_bridge.http2.pending_send_bytes`) reached 2.0 GB, and Envoy's
heap 2.1 GB. The only bound was Envoy's default circuit breaker of 1,024
requests, at which point Envoy began dropping mirrors.

Envoy applies no buffer limit to a mirror stream. A
`per_connection_buffer_limit_bytes` of 1 MiB on the bridge cluster was
measured and left the send buffer at 2.0 GB. The only bound Envoy offers is
the number of mirrors in flight, and one number cannot fit both kinds of
write:

- A cap of 32 mirrors held Envoy at 70 MB under the 2 MiB load.
- The same cap of 64 dropped 4.6% of 1-row writes arriving at about
  7,000 a second. A cap of 256 still dropped 1.7%, counted as mirrors
  waiting for a connection: most likely each worker opening a second
  connection past hyper's 200 streams on the first (see below).

So mirrors are split by size:

- The filter sets `x-tpx-mirror: large` on a captured request whose
  `content-length` is over 256 KiB (`LARGE_MIRROR_BYTES`), or that has a
  body and no readable length. A request that its headers end, such as a
  namespace delete, is never large. A client's own `x-tpx-` headers are
  removed first, as before.
- Envoy mirrors those to `tpx_bridge_large`, a second cluster on the same
  bridge port. It allows 32 mirrors in flight (`LARGE_MIRRORS_IN_FLIGHT`).
  With a connection up, Envoy drops a mirror past that at once rather than
  queue it. Up to 8 more (`LARGE_MIRRORS_PENDING`) may wait while a worker
  connects to the bridge.
- Every other mirror goes to `tpx_bridge` as before, with Envoy's default
  of 1,024 in flight.

The change trades unbounded memory for counted loss. A dropped mirror is a
capture loss, and some bursts that the bridge would have drained in time
are now dropped. The write itself is never delayed or failed. The bridge
counts the loss in `tpx_bridge_gap_total`, and Envoy counts it in
`cluster.tpx_bridge_large.upstream_rq_pending_overflow`. Such loss happens
only when large writes outrun the bridge. Before the change, the same load
lost writes too, once Envoy had grown to 2 GB.

What Envoy holds for mirrors is now bounded on both sides:

- Large: at most 40 bodies, 32 sending and 8 waiting for a connection.
  That is about 80 MB with 2 MiB bodies. With the largest body the bridge
  accepts (`max_body_bytes`, 256 MiB), 40 such writes at once would still
  be 10 GiB. Size the cap to the write sizes you expect.
- Small: at most 1,024 bodies of up to 256 KiB, so 256 MiB.

Order (P09-AC4) still holds within each cluster. The bridge now allows
1,024 streams on each HTTP/2 connection (`MIRROR_STREAMS`), Envoy's default
limit, so a worker never opens a second connection to `tpx_bridge`. At
hyper's default of 200, a mirror waiting for that second connection could
be overtaken by a later one on the first.

Across the two clusters, order holds for a client's sequential writes in
the steady state. A mirror's headers leave when its write starts, and the
client waits for that write's answer before it sends the next, which takes
at least the upload of its body. At the cap a large mirror is dropped, not
queued, so it cannot be overtaken. The exception is a mirror that waits
for a connection to the bridge, at Envoy's start or after the bridge
restarts or a connection drops. A later write's mirror on the other
cluster's open connection can overtake it. A connection to the bridge, a
local sidecar, takes well under a millisecond to open, against a
turbopuffer round trip of several, so the window is small, but it is not
zero. `p09_ac4_writes_either_side_of_the_large_mirror_threshold_keep_their_order`
checks the steady state: small and large writes alternating with
namespace deletes.

Measured on the capacity tier's mixed load (docs/product/perf/capacity.md),
Envoy's heap under 2 MiB captured writes fell from 2.0 GB to 81 MiB, and
the writes and the queries beside them ran faster. The bridge publishes
about 200 MiB/s there against about 650 MiB/s offered, so 66 to 75% of
those writes were dropped and counted, where main buffered the 20-second
burst in Envoy and lost almost none. Small, 19 MiB and 97 MiB writes held
the same memory as before, and small writes lost none either way.
