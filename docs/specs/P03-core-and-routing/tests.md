# P03 test plan

Everything here is tier 1: pure functions driven by values, no runtime, no
clock, no port.

| Criterion | Test |
| --- | --- |
| P03-AC1 | `tpx-route` `classify::tests::p03_ac1_every_route_in_the_table_classifies` and `p03_ac1_anything_else_is_none` |
| P03-AC2 | `tpx-route` `rewrite::tests::p03_ac2_rewrites_the_namespace_segment_and_keeps_the_query` |
| P03-AC3 | `tpx-route` `classify::tests::p03_ac3_encoded_slash_or_dot_dot_is_none` |
| P03-AC4 | `tpx-route` `list::tests::p03_ac4_client_prefix_is_appended_to_the_tenant_prefix` |
| P03-AC5 | `tpx-route` `response::tests::p03_ac5_list_drops_foreign_ids_and_strips_the_prefix` |
| P03-AC6 | `tpx-core` `secret::tests::p03_ac6_secret_string_formats_as_redacted` |

## Properties (`proptest`)

- Identifiers: any string matching `[A-Za-z0-9-_.]{1,128}` other than `.` and
  `..` parses, and round-trips through `as_str`; any string with a byte outside
  the set, or longer than 128, is refused.
- Classifier totality: for any method and any path, `classify` returns without
  panicking, and when it returns a namespace, the namespace is valid and
  appears verbatim as the third path segment.
- Rewrite: for any classified path and any physical namespace, the rewritten
  path classifies to the same route with the physical name as its namespace,
  and the query string is byte-for-byte unchanged.
- List scoping: for any client query, the scoped query has exactly one
  parameter whose decoded name is `prefix`, and its decoded value starts with
  the tenant prefix.
- List mapping: every id the client sees came from an upstream id that started
  with the tenant prefix.

## Negative cases named in P03.4

Wrong method per route, extra or missing segments, a trailing slash, an empty
namespace, an overlong namespace, `.` and `..`, `%2F` and `%2f`, a double
slash, a fragment, and the unsupported routes (`export`, v1 write and query,
anything under `/v3`).

## Not tested here

- That turbopuffer accepts the rewritten paths: tier 2 and 3 (P07).
- The bench binary's numbers: they are recorded, not asserted, until P07 sets
  budgets. `xtask bench`'s parsing of valgrind and cargo output, the per-call
  arithmetic and the gate's record check have unit tests; the process
  spawning does not, like the other cargo wrappers in `xtask`.
