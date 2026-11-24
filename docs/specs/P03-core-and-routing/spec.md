# P03 spec: core types, route classifier, namespace rewrite

Source: [docs/plan/phases/P03-core-and-routing.md](../../plan/phases/P03-core-and-routing.md).

## Problem

P04 to P07 each code against a vocabulary that does not exist yet: what a
tenant, a namespace, a grant and a route are, what the resolver trait looks
like, how a secret is held and how time is read. Without it, parallel threads
invent incompatible versions. The request-side routing (which route a request
is, which namespace segment to replace, how list is scoped to one tenant) is
also the first place tenant isolation can fail, so it is pure, table-driven and
tested before anything calls it.

## Scope

In:

- `tpx-core`: validated identifiers (`TenantId`, `LogicalNamespace`,
  `PhysicalNamespace`, `ListPrefix`, `Region`, `OperationToken`), `Route`,
  `Grant`, `Credential`, `Kms`, `KmsProvider`, `Permissions`, `Fingerprint`,
  `KeyHeaders`, `SecretString` and `SecretBytes`, `Clock` with `SystemClock`
  and `FakeClock`, the `Resolver` trait with `ResolveRequest`, `Resolved` and
  `ResolveError`, and `ErrorCode` with the error mapping table.
- `tpx-route`: `classify`, `rewrite_path`, `rewrite_list_path`,
  `scope_list_query`, `map_list_response`, `map_metadata_response` and
  `local_reply`.
- Instruction-count benches for classify and rewrite in `tpx-bench`, run by
  `cargo xtask bench`, with the numbers recorded in
  `crates/tpx-bench/baselines/instructions.json`.
- The P03 row in the gate table.

Out:

- The proto and its decoding (P05), the fingerprint computation and cache
  (P06), the filter state machine and `EnvoyActions` (P07), the body scanner
  (P04).
- A cargo-fuzz target for `tpx-route`. The `xtask fuzz` stub names P03 as well
  as P04, but the P03 task list has no fuzz task; the classifier's totality is
  a `proptest` here, and the fuzz target is left to whoever builds `xtask
  fuzz` in P04.
- Allocation counts. The bench records instructions only; P07 adds
  allocations for the whole hit path.

## Acceptance criteria

`xtask trace` fails on a declared criterion with no test, and runs on every
commit, so each criterion below is declared (bold id) in the commit that adds
its test; until then it is marked pending.

- P03-AC1 (pending) Given each route in the route table, when classified, then the route and namespace are returned; given any other method or path, then `None`.
- P03-AC2 (pending) Given `/v2/namespaces/orders/query?x=1` and physical `t_acme__orders`, when rewritten, then the result is `/v2/namespaces/t_acme__orders/query?x=1`.
- P03-AC3 (pending) Given a percent-encoded `/` or `..` in the namespace segment, when classified, then `None`.
- P03-AC4 (pending) Given a list query with a client `prefix=foo` and tenant prefix `t_acme__`, when scoped, then the upstream prefix is `t_acme__foo`.
- P03-AC5 (pending) Given a list response with ids `t_acme__a`, `t_other__b`, when mapped, then the client sees only `a`.
- P03-AC6 (pending) Given a `SecretString`, when formatted with `{:?}` or `{}`, then the output is `[redacted]`.

## Decisions made while building

- **Namespace names.** Logical and physical namespaces both match
  `[A-Za-z0-9-_.]{1,128}`, and `.` and `..` are refused as whole names, so a
  segment can never mean "this directory" or "the parent" to anything that
  normalises paths. A `%` is outside the character set, so every
  percent-encoded namespace segment is refused, not decoded.
- **List prefix.** `ListPrefix` has the same character set and must be
  non-empty. An empty prefix would scope a list to every tenant, so a grant
  without one cannot serve `List` (the filter replies `invalid_grant`).
- **`physical_namespace` is optional in `Grant`.** A grant for `List` has no
  namespace, only a prefix. Every other route needs one.
- **The scoped list query** keeps exactly one `prefix` parameter: the tenant
  prefix followed by the client's raw value. Parameter names are
  percent-decoded before comparing, so `pr%65fix=` cannot smuggle a second
  prefix past the check, and `;` is treated as a separator like `&`. Because
  the tenant prefix is made only of unreserved characters, the decoded
  upstream prefix always starts with it, whatever the client sent.
- **Permissions per route.** `DeleteNamespace` needs `allow_delete_namespace`,
  `PatchMetadata` needs `allow_patch_metadata`, `Recall` needs `allow_recall`,
  and `AsyncCopy` needs `allow_copy_and_branch` because it always copies.
  Copy and branch inside a `Write` body are checked by P08 when the scanner
  sees them.
- **`GetMetadata` is classified on both `/v1/` and `/v2/`.** The plan's route
  table says `GET /v2/namespaces/{ns}/metadata`; turbopuffer's published docs
  (checked 2026-11-24) show `GET /v1/namespaces/:namespace/metadata`. Both are
  the same read with the same response, so both are accepted and the version
  is preserved by the rewrite. The route table in the architecture docs says so.
- **Metadata response mapping.** turbopuffer's documented metadata response
  carries no namespace name. `map_metadata_response` therefore returns the body
  unchanged unless it contains the physical name or the tenant prefix
  somewhere, and only then parses it and maps string values under `id`,
  `namespace` and `*_namespace` keys back to the logical name. The common case
  costs one substring search and no allocation.
- **List response shape.** The docs describe `{"namespaces":[{"id":...}],
  "next_cursor":...}` but show a bare array in one example. Both are mapped;
  anything else is `MapError::InvalidBody`. `next_cursor` is opaque and passes
  through.
- **Secrets.** `SecretString` and `SecretBytes` zeroize on drop, print
  `[redacted]`, implement neither `Deref` nor `PartialEq`, and give their value
  only through `expose()`. Request header values sent to the resolver are
  `SecretBytes`, because they carry the client's token.
- **`Kms` does not print its key name or context values.** Rule 7 of
  `AGENTS.md` keeps CMEK keys out of logs; `Debug` shows the provider and the
  context keys only.
- **The clock** returns a monotonic `Timestamp` (nanoseconds since the clock's
  own origin) and, separately, wall time. `FakeClock` never reads the real
  clock, so tests are deterministic.
- **The `Resolver` trait** is written as `fn resolve(&self, req) -> impl
  Future<Output = ...> + Send`, which implementations satisfy with `async fn`.
  The `Send` bound lets P07 run resolves on the module's runtime.
- **Local replies** are static: each `ErrorCode` has a `&'static str` body, so
  building one allocates nothing.

## Open questions

- **Async copy's path.** The plan's route table has `POST
  /v2/namespaces/{ns}/async`. turbopuffer's API overview shows async copy as
  `POST /v2/namespaces/{ns}` with `Prefer: respond-async` and a
  `copy_from_namespace` body, polled at `/v1/namespaces/{ns}/operations/{token}`.
  P03 classifies what the plan says; the documented form classifies as `Write`,
  whose body P08 scans for `copy_from_namespace` anyway, so isolation holds
  either way. P07 or P08 should settle whether `AsyncCopy` stays as its own
  route. Not blocking.
