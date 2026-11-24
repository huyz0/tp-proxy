# 0004. Tenant resolution is a gRPC service over a Unix socket, behind a trait

Status: Accepted
Date: 2026-11-24
Plan decision: D4 in [00-requirements.md](../plan/00-requirements.md)

## Context

The tenant comes from request headers, sometimes by non-trivial parsing (R4), and the operator owns that logic. The proxy must not embed operator-specific parsing. pgprox ADR-0003 and ADR-0017 solved the same problem with a sidecar and a frozen proto, and it worked.

## Decision

The proxy sends all request headers, the logical namespace and the route to a resolver over gRPC on a Unix socket, using `proto/tpx/resolver/v1/resolver.proto`, which this repository owns and freezes at v1. The client sits behind a Rust trait in `tpx-core`, so an in-process resolver can replace the sidecar without touching the filter. A mock resolver ships in this repository for tests.

## Consequences

- Operators write the resolver in any language and deploy it as a sidecar.
- A Unix socket keeps the miss path at local IPC cost, not a network hop.
- The proto is a public contract: field numbers are never reused, fields never removed, zero values are safe defaults, and breaking changes are `v2` (see docs/standards/contracts.md).
- The resolver is a dependency on the miss path. Its unavailability is a 503 unless a cached grant exists (ADR 0006).

## Alternatives rejected

**Plugin compiled into the module.** No IPC at all. Rejected because operators would rebuild the module, tying their release cycle to Envoy's ABI.

**HTTP/JSON sidecar.** Easier to write by hand. Rejected because gRPC gives a typed contract, deadlines and status codes that map cleanly to refusal versus unavailability.
