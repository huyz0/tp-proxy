# P05 spec: resolver contract, mock resolver, client

Source: [docs/plan/phases/P05-resolver-contract.md](../../plan/phases/P05-resolver-contract.md).

## Problem

P03 fixed the `Resolver` trait the filter calls. Nothing implements it yet over
the wire. P06 and P07 need three things: a real client for the sidecar that
fails in the documented way when the sidecar is slow, down or wrong; a fake
for tier 1 tests; and a mock resolver binary for the Docker tiers. The proto
the operator implements is a public contract, so it is frozen here.

## Scope

In:

- `proto/tpx/resolver/v1/resolver.proto` with its frozen header, generated at
  build time by `protox` and `tonic-prost-build` (ADR 0020).
- `tpx-resolver`: request encoding, response decoding and validation into
  `tpx-core` types, the gRPC status mapping, and `GrpcResolver`, a tonic client
  over a Unix socket that implements `Resolver`.
- `tpx-mock-resolver`: the prefix-driven mock over a Unix socket, with a call
  counter on a side port.
- `FakeResolver` in `tpx-testkit`, with the same prefix behaviours.
- Integration tests over a real socket behind the `integration` feature, and
  the P05 gate row.

Out:

- Caching, singleflight and `WatchInvalidations` consumption (P06).
- Calling the client from the filter or the module (P07).
- Metrics for resolver calls (P07 adds module metrics, ADR 0019).

## Acceptance criteria

`xtask trace` runs on every commit, so each criterion is declared (bold id) in
the commit that adds its test; until then it is marked pending.

- **P05-AC1** Given a response with an empty `key_headers`, when decoded, then it is rejected as `invalid_grant`.
- **P05-AC2** Given `PERMISSION_DENIED`, when mapped, then refused; given `DEADLINE_EXCEEDED` or `UNAVAILABLE`, then unavailable.
- **P05-AC3** Given a resolver that sleeps 200 ms and a 50 ms deadline, when called, then unavailable within 60 ms.
- **P05-AC4** Given the resolver socket absent at startup, when the client starts, then it starts, calls fail as unavailable, and succeed once the socket appears.
- **P05-AC5** Given an `api_key` credential, when the grant is formatted for a log, then the key does not appear.
- **P05-AC6** Given `x-tenant: nokms-acme`, when the mock resolves, then the grant has no `kms`; given `noctx-acme`, then a key and an empty context.

## Decisions made while building

- **Route numbers.** `WRITE = 1` and `QUERY = 2` as the plan gives them, then
  the rest of the route table in order (ADR 0020).
- **A grant must serve its route.** Decode refuses a namespace route's grant
  without a physical namespace, and a `List` grant without a list prefix, on
  top of `Grant::validate`. A missing `grant` message decodes as all zero
  values and so fails the same way, with no extra defect variant.
- **An empty `secret_ref` or `api_key` is no credential** (`MissingCredential`).
  An unknown `KmsProvider` number is treated like `UNSPECIFIED`.
- **`UNAVAILABLE` maps to `Unavailable::NotConnected`**, the same as a
  transport failure, since tonic reports both with that code. Every other
  non-refusal code keeps its number in `Unavailable::Status`.
- **Reconnect is tonic's, spaced by a backoff, not a background loop.** The
  plan says "reconnect with backoff in the background". The channel is
  created lazy (`connect_with_connector_lazy`), so starting never touches the
  socket and a dropped connection is re-dialled by tonic on the next call. The
  connector is gated by an exponential backoff on the injected clock (10 ms
  doubling to 1 s, reset on success): while it runs, a call fails at once as
  `Unavailable::NotConnected` without a syscall. A background task would only
  pre-dial a socket nobody is waiting on; the miss path pays at most one Unix
  socket connect, which is microseconds. The phase file says so.
- **The deadline is enforced twice, on purpose.** The client sends it as
  `grpc-timeout`, so a resolver can give up too, and tonic enforces that
  header locally, reporting `CANCELLED` "Timeout expired"; the client maps
  that to `DeadlineExceeded`. A `tokio::time::timeout` of the same length
  around the call bounds the connect as well.
- **Starting outside a Tokio runtime is `StartError::NoRuntime`**, not a
  panic: tonic's channel spawns its worker, which would otherwise panic inside
  Envoy.
- **One behaviour table for the mock and the fake.** The prefix behaviours
  live in `tpx_testkit::resolver::prefix_plan`, and the mock binary answers
  from it through `encode_response`, so a tier 1 test with `FakeResolver` and
  a Docker test with the mock see a tenant behave the same. The tenant id is
  the whole `x-tenant` value, and `slow-<ms>-` composes with the `nokms-` and
  `noctx-` shapes. A missing `x-tenant` is `UNAUTHENTICATED`; a value that
  cannot make a valid tenant or physical namespace is `INVALID_ARGUMENT`.
- **The call counter counts every `Resolve`**, refusals included, and
  `DELETE /_mock/calls` resets it, so one stack can serve several tests.
- **Mock tier 1 coverage.** The mock's `serve` takes connection streams, so
  tier 1 drives both its gRPC and HTTP sides over in-memory duplex streams.
  The binary tests bind only a Unix socket in a temporary directory and use a
  TEST-NET address for the side port, so no tier 1 test opens a TCP port.
- **The integration tests live in `tpx-mock-resolver`**, which already
  depends on the client, rather than making `tpx-resolver` dev-depend on the
  crate that depends on it. Each test runs the mock on its own runtime, so
  dropping it closes every connection, as a resolver process exiting would.
- **The gate row** runs `ci`, checks the proto's frozen header comes before
  `syntax`, traces the criteria, holds `tpx-resolver` at its coverage floor,
  and runs `cargo test -p tpx-mock-resolver --features integration`.
- **Proto messages that carry secrets print redacted.** `build.rs` skips the
  derived `Debug` of `Header`, `Credential` (and its `source`) and `Kms`, and
  `redact.rs` writes one that hides header values, API keys and key names, so
  `{:?}` on any request, response or `tonic::Request` is safe to log.
- **The credential is decoded first.** An `api_key` becomes a zeroizing
  `SecretString` before any other check can reject the response and drop it.
- **Calls run on the client's runtime.** `GrpcResolver` keeps the handle
  `start` ran on and spawns each call there, so a resolve polled from Envoy's
  worker or another executor cannot reach a Tokio timer outside a runtime.
- **Config is validated** (`StartError::InvalidConfig` for a zero deadline or
  backoff, or a cap below the start), and the channel sends HTTP/2 keepalive
  pings (10 s, 2 s timeout), so a resolver that died without closing its
  socket is dropped and re-dialled.
