# P05 test plan

Tier 1 runs in `cargo xtask ci` and drives the client over an in-memory
duplex stream with Tokio's paused clock: no listener, no port, no real sleep.
One tier 1 test dials a socket path that does not exist, to cover the real
connector's failure and its backoff.
The integration tests bind a real Unix socket in a temporary directory, read
the wall clock to judge the deadline, and run only with `--features
integration` from `cargo xtask gate P05`.

| Criterion | Test |
| --- | --- |
| P05-AC1 | `tpx-resolver` `codec::tests::p05_ac1_empty_key_headers_is_invalid_grant` |
| P05-AC2 | `tpx-resolver` `codec::tests::p05_ac2_status_codes_map_to_refused_or_unavailable` |
| P05-AC3 | `tpx-mock-resolver` `tests/integration.rs` `p05_ac3_a_slow_resolver_is_unavailable_within_60_ms` (integration) |
| P05-AC4 | `tpx-mock-resolver` `tests/integration.rs` `p05_ac4_starts_without_the_socket_and_recovers_when_it_appears` (integration); tier 1 also has `client::tests::a_missing_socket_starts_and_fails_calls_as_unavailable` |
| P05-AC5 | `tpx-resolver` `codec::tests::p05_ac5_api_key_is_not_in_formatted_grant` |
| P05-AC6 | `tpx-mock-resolver` `tests::p05_ac6_nokms_has_no_kms_and_noctx_has_an_empty_context` |

## Rejections named in P05.2

Each is its own case: empty tenant, tenant with a byte outside `!`..`~`, empty
`key_headers`, a `key_headers` name that is not a header name, no grant, an
empty or invalid region, an invalid physical namespace, a namespace route
without a physical namespace, `List` without a list prefix, an invalid list
prefix, a physical namespace outside the list prefix, no credential, an empty
`secret_ref`, an empty or non-UTF-8 `api_key`, `kms` with provider
`UNSPECIFIED` or an unknown number, and `kms` with an empty key name.

## Also covered

- Tier 1 `client::tests::a_slow_resolver_is_cut_off_at_the_deadline` checks
  the deadline on the paused clock, so a regression fails `ci` before the
  gate.
- Integration `a_restarted_resolver_is_reconnected_and_refusals_cross_the_socket`:
  refusal and unavailability over the real socket, the call counter, and a
  resolver stopped and restarted on the same path while the client runs.

## Not tested here

- That Envoy's worker is never blocked by a resolve: P07, on the harness.
- Resolver latency budgets: P07 and P12, on the harness.
