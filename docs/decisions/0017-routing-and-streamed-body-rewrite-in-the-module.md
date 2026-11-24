# 0017. Region routing by header and route-cache clear; write bodies rewritten chunk by chunk

Status: Accepted
Date: 2026-11-24
Plan questions: Q2 and Q5 in [P01](../plan/phases/P01-envoy-spike.md). Confirms [0010](0010-write-bodies-are-streamed-through-a-scanner.md).

## Context

The module must send each request to its tenant's region cluster and rewrite
the namespace in `:path`. On writes, it must insert the encryption object
right after the body's opening brace without buffering bodies that can be
large. P01 tested both on stock Envoy v1.37.0 against a recording HTTP/2
upstream.

## Decision

**Routing.** The module sets `:path` and `x-tpx-cluster: <region>`, then calls
`clear_route_cache()` once both are final, either inline or in
`on_scheduled`. The route table holds one header-matched route per region
cluster.

**Body.** For write routes, the module removes `content-length` at the header
phase. It then scans each received chunk in `on_request_body` and returns
`Continue`. When a chunk holds the first `{`, the module copies that one
chunk, drains it, and appends the spliced version. The SDK can only drain
from the front and append at the back, so editing one chunk means copying
it. The turbopuffer clusters speak HTTP/2, so a body without
`content-length` needs no chunked encoding.

Measured results (passing):

- P01-AC2 (`p01_ac2_cluster_header_routes`): `x-tpx-cluster: b` reached
  cluster `b`, and `a` (or no header) reached `a`, both inline and after a
  resume. The upstream saw the rewritten path over HTTP/2.
- P01-AC5 (`p01_ac5_streamed_body_injection`): a 64 MiB body with 30 bytes
  inserted arrived exactly (length and SHA-256), without `content-length`.
  Envoy's RSS grew **18 to 19 MiB** inline and **3 to 5 MiB** when the body
  arrived during a pause (budget 32 MiB).
- The module adds nothing measurable to memory. Router-only Envoy peaks at
  about 17 MiB of allocation for 64 or 256 MiB bodies alike, so the body is
  never held whole.
- A body that arrives entirely during a pause is injected in `on_scheduled`
  (`p01_q5_inject_into_body_buffered_during_pause`).
- Responses are not buffered: the first of four chunks sent 100 ms apart
  reached the client at about 1.3 ms (`p01_response_passthrough_streams`).

## Consequences

- P04's scanner works on chunk boundaries. Only the chunk holding the splice
  point needs copying; the probe also copies the chunks before it while it
  looks for `{`, which P07 avoids by scanning the borrowed slices first.
- A mirrored write costs a second window of about 15 MiB while in flight
  (about 31 MiB in total for one 64 MiB write). P09 sizes the bridge and
  mirror limits with that in mind.
- The hit path's measured cost (25 to 50 µs p50 in the spike, which includes
  per-request `String` copies and a route re-match) is the number P07
  measures itself against.

## Alternatives rejected

**Dynamic forward proxy keyed on `:authority`.** Not needed: header-matched
routes with a route-cache clear work, and they keep Envoy's per-cluster
pools and TLS.

**Buffer write bodies up to a cap and refuse larger ones with 413.** Not
needed: streaming works.
