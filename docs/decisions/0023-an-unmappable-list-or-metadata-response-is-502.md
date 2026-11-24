# 0023. A list or metadata response the proxy cannot map is replaced by 502 `upstream_response_invalid`

Status: Accepted
Date: 2026-11-24
Plan task: P07.4 in [P07](../plan/phases/P07-filter-and-module-routing.md). Adds a row to the error mapping table and a variant to `tpx_core::ErrorCode`.

## Context

List and metadata responses carry physical namespace names, so the filter
buffers them and maps them back to logical names (`tpx_route::map_list_response`,
`map_metadata_response`). The P03 contract says that when a list body cannot
be read the filter must not forward it, since it may hold other tenants'
ids. It does not say what to send instead, and none of the nine codes in the
error mapping table fits: they all describe the request or the resolver,
not the upstream response.

## Decision

- `ErrorCode` gains `UpstreamResponseInvalid`: 502,
  `upstream_response_invalid`, "the upstream response could not be mapped
  to the tenant's names". `tpx_route::local_reply` gains its body.
- When a 2xx list or metadata response cannot be mapped, or arrives with a
  `content-encoding` other than `identity`, the filter replaces it: status
  502, `content-type: application/json`, that body. The upstream body is
  dropped. Non-2xx responses pass through untouched, as before.
- The filter removes the client's `accept-encoding` on list and metadata
  requests, so a compressed answer is an upstream fault, not the normal
  case.

## Consequences

- A client sees a turbopuffer-shaped error rather than another tenant's
  ids or a body truncated by the proxy.
- `ErrorCode::ALL` grows to ten; every exhaustive match (core, route) was
  updated in the same commit.
- Response mapping never decompresses, so it stays allocation-light and
  crypto-free.

## Alternatives rejected

**Reuse `invalid_grant` (502).** Same status, but its message blames the
resolver, which would send an operator to the wrong component.

**Forward the body untouched.** For metadata it would leak the physical
name; for list, other tenants' namespaces.

**Decompress gzip responses.** Adds a codec to the module for a case the
proxy avoids by stripping `accept-encoding`.
