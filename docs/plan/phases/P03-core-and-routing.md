# P03: Core types, route classifier, namespace rewrite

**Goal.** The pure vocabulary every other crate uses, and the request-side
routing logic, at 95% coverage.

**Depends on.** P00. **Unblocks.** P04, P05, P06, P07.

## Scope

- `tpx-core`: `TenantId`, `LogicalNamespace`, `PhysicalNamespace` (validated
  against `[A-Za-z0-9-_.]{1,128}`), `Region`, `Route`, `Grant`, `Kms`,
  `KmsProvider`, `Permissions`, `Fingerprint`, `KeyHeaders`, `SecretString`
  (zeroizing, `[redacted]` in `Debug` and `Display`, no `Deref`, `expose()`),
  `Clock` trait with `SystemClock` and `FakeClock`, the `Resolver` trait
  (`async fn resolve(&self, req: ResolveRequest) -> Result<Resolved, ResolveError>`),
  error types with the codes from the error mapping table.
- `tpx-route`: `classify(method, path) -> Option<(Route, Option<LogicalNamespace>, extra)>`
  for every row of the route table; `rewrite_path(route, path, physical)` that
  replaces exactly the namespace segment and preserves the query string;
  `scope_list_query(query, list_prefix)` forcing `prefix`; `map_list_response`
  and `map_metadata_response` that strip the physical prefix and drop foreign ids;
  `local_reply(code)` producing turbopuffer's error JSON.

## Tasks

| ID | Task |
| --- | --- |
| P03.1 | Identifier newtypes with validation and property tests |
| P03.2 | `SecretString` and `Clock` |
| P03.3 | `Grant`, `Kms`, `Permissions`, `Resolver` trait, errors |
| P03.4 | Route classifier with a table-driven test per route and negative cases (wrong method, extra segments, encoded slashes, empty namespace, overlong name) |
| P03.5 | Path rewrite and list scoping |
| P03.6 | Response mapping for list and metadata |
| P03.7 | Local reply builder and error code table |
| P03.8 | Instruction-count benches for classify and rewrite (`tpx-bench` harness) |

## Acceptance criteria

- **P03-AC1** Given each route in the route table, when classified, then the route and namespace are returned; given any other method or path, then `None`.
- **P03-AC2** Given `/v2/namespaces/orders/query?x=1` and physical `t_acme__orders`, when rewritten, then the result is `/v2/namespaces/t_acme__orders/query?x=1`.
- **P03-AC3** Given a percent-encoded `/` or `..` in the namespace segment, when classified, then `None`.
- **P03-AC4** Given a list query with a client `prefix=foo` and tenant prefix `t_acme__`, when scoped, then the upstream prefix is `t_acme__foo`.
- **P03-AC5** Given a list response with ids `t_acme__a`, `t_other__b`, when mapped, then the client sees only `a`.
- **P03-AC6** Given a `SecretString`, when formatted with `{:?}` or `{}`, then the output is `[redacted]`.

## Gate

`cargo xtask gate P03`: `ci` passes, 95% coverage for `tpx-core` and `tpx-route`, criteria traced, benches recorded.
