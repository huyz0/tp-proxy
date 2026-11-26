# 0011. Capture uses Envoy request mirroring and the access log, joined in a bridge

Status: Accepted; its mirror half superseded by [0031](0031-captured-writes-wait-for-the-bridge.md) in P13; outcomes are matched by stream, not request id, since P16; records leave in completion order since [0035](0035-capture-records-leave-in-completion-order.md)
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
