# P05: Resolver contract, mock resolver, client

**Goal.** The frozen `tpx.resolver.v1` contract, a real client, and the mock
resolver every e2e test uses.

**Depends on.** P03. **Unblocks.** P06, P07.

## Scope

- `proto/tpx/resolver/v1/resolver.proto` exactly as in
  [../01-architecture.md](../01-architecture.md), with the versioning rules in its
  header and ADR 0020 freezing it.
- `tpx-resolver`: tonic client over a Unix socket (`connect_with_connector`), one
  shared channel, per-call deadline in milliseconds (config, default 50 ms),
  reconnect with backoff (tonic re-dials a lazy channel on the next call, and a
  backoff on the injected clock spaces the attempts; see the P05 spec), startup
  does not fail if the resolver is down (requests get 503 until it is up). Maps proto to `tpx-core` types and
  validates: non-empty tenant, non-empty `key_headers`, physical namespace valid,
  provider not `UNSPECIFIED` when `kms` is present. Maps status codes to refused
  or unavailable. API keys wrapped in `SecretString` at decode; the request copy
  of header values is zeroized after send.
- `tpx-mock-resolver` binary with the prefix behaviours in
  [../03-testing-and-performance.md](../03-testing-and-performance.md) and a call counter.
- `FakeResolver` in `tpx-testkit` implementing the `Resolver` trait.

## Tasks

| ID | Task |
| --- | --- |
| P05.1 | Proto, build script, ADR 0020 |
| P05.2 | Decode and validation into core types, with tests for every rejection |
| P05.3 | UDS client, deadline, status mapping, reconnect with backoff |
| P05.4 | Mock resolver binary and call counter |
| P05.5 | `FakeResolver` |
| P05.6 | Integration tests over a real socket (feature `integration`) |

## Acceptance criteria

- **P05-AC1** Given a response with an empty `key_headers`, when decoded, then it is rejected as `invalid_grant`.
- **P05-AC2** Given `PERMISSION_DENIED`, when mapped, then refused; given `DEADLINE_EXCEEDED` or `UNAVAILABLE`, then unavailable.
- **P05-AC3** Given a resolver that sleeps 200 ms and a 50 ms deadline, when called, then unavailable within 60 ms.
- **P05-AC4** Given the resolver socket absent at startup, when the client starts, then it starts, calls fail as unavailable, and succeed once the socket appears.
- **P05-AC5** Given an `api_key` credential, when the grant is formatted for a log, then the key does not appear.
- **P05-AC6** Given `x-tenant: nokms-acme`, when the mock resolves, then the grant has no `kms`; given `noctx-acme`, then a key and an empty context.

## Gate

`cargo xtask gate P05`: `ci` passes, coverage at least 85% for `tpx-resolver`, integration tests pass, the proto has the frozen header, criteria traced.
