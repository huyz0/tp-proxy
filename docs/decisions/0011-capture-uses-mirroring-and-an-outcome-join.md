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
