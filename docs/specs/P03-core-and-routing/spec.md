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

- **P03-AC1** Given each route in the route table, when classified, then the route and namespace are returned; given any other method or path, then `None`.
- **P03-AC2** Given `/v2/namespaces/orders/query?x=1` and physical `t_acme__orders`, when rewritten, then the result is `/v2/namespaces/t_acme__orders/query?x=1`.
- **P03-AC3** Given a percent-encoded `/` or `..` in the namespace segment, when classified, then `None`.
- **P03-AC4** Given a list query with a client `prefix=foo` and tenant prefix `t_acme__`, when scoped, then the upstream prefix is `t_acme__foo`.
- **P03-AC5** Given a list response with ids `t_acme__a`, `t_other__b`, when mapped, then the client sees only `a`.
- **P03-AC6** Given a `SecretString`, when formatted with `{:?}` or `{}`, then the output is `[redacted]`.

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
- **`classify` borrows.** `Classified<'a>` holds a `LogicalNamespaceRef<'a>`
  and the token as validated `&str`s, so a cache hit allocates nothing until
  the rewrite. Identifiers implement `Borrow<str>`, so P06 can look up a map
  keyed by `LogicalNamespace` with the borrowed text.
- **Pseudo-headers in `key_headers`.** Envoy presents an HTTP/1 `Host` as
  `:authority`, so a resolver that picks the tenant by host must be able to
  name it. `KeyHeaders` accepts HTTP tokens and `:authority`, `:method`,
  `:path` and `:scheme`; the resolver receives the headers as Envoy holds them.
- **List prefixes must not overlap.** Scoping and response mapping isolate
  tenants only if no tenant's prefix is a prefix of another's. That is the
  resolver's contract, stated in the proto comment and `security.md`;
  `Grant::validate` refuses a grant whose physical namespace is outside its own
  prefix (`GrantDefect::PhysicalOutsidePrefix`), and P05 calls it at decode.
- **Grants fail closed.** `Grant::physical_for(route)` and
  `Grant::list_prefix()` return `GrantDefect` when the field is absent, so the
  filter answers `invalid_grant` instead of forgetting a check.
- **The resolver trait is not object safe.** `impl Future` avoids boxing every
  resolve; the filter is generic over `R: Resolver`.
- **List responses are re-serialised** through `serde_json::Value`: key order
  is not kept and numbers beyond `f64` or `u64` precision may change in the
  last digit. Harmless for namespace ids, the only field read.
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
- **`PollOperation` responses are not mapped.** An async copy's status body
  may name physical namespaces, and the operation token is not bound to the
  tenant that started it. P07 or P08 should decide whether to map the body
  and how to bind tokens. Not blocking for P03, which only classifies.
