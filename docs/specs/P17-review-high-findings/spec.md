# P17 spec: review fixes, the remaining high findings

## Problem

The review of 2026-11-26 found:

1. **H6.** No code consumed `WatchInvalidations`, though the guide said
   the proxy drops a revoked grant at once. A revocation waited for the
   grant's TTL, and longer while the resolver was down.
2. **H7.** A 202's `Location` left the proxy with the physical
   namespace. A client that followed it polled a double-prefixed name,
   and learnt its tenant's naming scheme.
3. **H8.** The ext_proc backend refused a `capture` block: a deployment
   that chose it for crash isolation could not capture or replay.
4. **H9.** The bridge's `/ready` was a constant 200 even with its
   pipeline dead; ext_proc and Envoy had nothing a load balancer could
   probe.
5. **H10.** CI ran only the `mocks` tier; the tiers that hold tenant
   isolation, credential stripping and capture ran only by hand.
6. **H11.** Stock Envoy runs as uid 101 and could not connect to a
   resolver or ext_proc socket created by root, so the guide's
   `docker run` answered 503 to everything. Every Docker tier hid it by
   running Envoy as root.

## Design

Each task adds its design and acceptance criteria here with its tests.
