# 0020. The resolver proto is frozen at v1, compiled in Rust, with its status mapping

Status: Accepted
Date: 2026-11-24
Plan task: P05.1 in [P05](../plan/phases/P05-resolver-contract.md). Freezes the contract of [0004](0004-tenant-resolution-is-a-grpc-sidecar-behind-a-trait.md) and [0005](0005-the-resolver-returns-key-headers-for-fingerprint-caching.md).

## Context

ADR 0004 puts tenant resolution in a sidecar the operator writes, so
`proto/tpx/resolver/v1/resolver.proto` is a public contract from the first
commit that depends on it. P06 (cache) and P07 (filter) code against the
decoded types, and operators code against the proto. The plan fixes the
messages in `docs/plan/01-architecture.md` but leaves three things open: the
numbers of the `Route` enum ("one per row of the route table"), how the proto
is compiled, and how the request copy of header values is wiped.

## Decision

- The proto is the architecture's text, with its frozen header: field numbers
  are never reused, fields never removed, a zero value is the safe default,
  additive changes stay in v1, and a breaking change is `tpx.resolver.v2`
  served alongside v1. `cargo xtask gate P05` checks the header is present.
- `Route` numbers follow the plan's two given values and then the route
  table: `WRITE = 1`, `QUERY = 2`, `ASYNC_COPY = 3`, `EXPLAIN_QUERY = 4`,
  `DELETE_NAMESPACE = 5`, `GET_SCHEMA = 6`, `UPDATE_SCHEMA = 7`,
  `GET_METADATA = 8`, `PATCH_METADATA = 9`, `HINT_CACHE_WARM = 10`,
  `RECALL = 11`, `POLL_OPERATION = 12`, `LIST = 13`. A new route takes the
  next number.
- The status mapping is part of the contract: `UNAUTHENTICATED`,
  `PERMISSION_DENIED`, `NOT_FOUND` and `INVALID_ARGUMENT` are refusals;
  every other status, including `DEADLINE_EXCEEDED` and a transport failure,
  is unavailability.
- `tpx-resolver`'s build script compiles the proto with `protox`, a protobuf
  compiler written in Rust, and generates with `tonic-prost-build`. No build
  host needs `protoc`. The generated code lives in `OUT_DIR` and is never
  checked in, so it cannot be edited by hand.
- `Header.value` is generated as `bytes::Bytes`. The client builds each value
  over an owner that zeroizes its buffer on drop, so the request copy of a
  bearer token is wiped as soon as the encoder releases it, not left in freed
  memory.
- `Kms.encryption_context` is generated as a `BTreeMap`, the type `tpx-core`
  holds it in, so decode moves it without re-sorting.
- The client and the server are both generated in `tpx-resolver`. The mock
  resolver serves the same generated trait, so the mock and the client cannot
  drift from each other or from the proto.

## Consequences

- A resolver written in any language compiles the same file. A field the proxy
  later adds is ignored by an older resolver, and its zero value grants
  nothing, so old resolvers stay safe.
- Building the proto adds `protox` and `tonic-prost-build` as build
  dependencies of `tpx-resolver` only; nothing they pull is linked.
- The zeroizing owner covers the copy the client makes. tonic's own encode
  buffer and the HTTP/2 frames still hold the bytes until they are reused or
  freed; wiping those would need a custom transport, which is not worth it for
  a Unix socket between two processes the operator already trusts.
- The same holds for the receive side: the client wraps an `api_key` in a
  zeroizing secret first thing, but tonic's decode buffer is not wiped.
- prost derives a `Debug` that prints every field, so `Header`, `Credential`
  and `Kms` skip it and carry a hand-written one that redacts header values,
  API keys and key names. `xtask secrets` cannot see a `{:?}` on a message,
  so this is the guard.
- `WatchInvalidations` is in the proto from v1 so P06 can use it without a
  contract change; the mock answers it `UNIMPLEMENTED`, which the proxy must
  tolerate.

## Alternatives rejected

**`prost-build` with `protoc`.** The usual route. Rejected because every
developer machine, CI runner and image would need a matching `protoc`, and a
version skew changes generated code silently.

**Checking the generated code in.** Builds without a code generator. Rejected
because it can be edited by hand (behavior.md forbids it) and drift from the
proto unnoticed.

**Prefixed enum values (`ROUTE_WRITE`).** The protobuf style guide prefers
them. Rejected because the plan's text names them `WRITE` and `QUERY`, the
generated Rust strips the prefix either way, and the enums in this package do
not collide.

**A separate proto crate.** Would let the mock depend on messages without the
client. Rejected as one more crate for no gain: the mock already depends on
`tpx-resolver` for decoding.
