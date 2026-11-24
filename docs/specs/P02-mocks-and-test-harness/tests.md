# P02 test plan

| Criterion | Test | Tier |
| --- | --- | --- |
| P02-AC1 | `tpx-mock-tpuf` `app::tests::p02_ac1_unknown_top_level_write_field_succeeds`; `tpx-testkit` `tests/mocks.rs::p02_ac1_minifugu_refuses_an_unknown_write_field_the_mock_accepts` | 1, Docker |
| P02-AC2 | `app::tests::p02_ac2_spec_violation_is_400_and_recorded` | 1 |
| P02-AC3 | `app::tests::p02_ac3_a_changed_key_or_context_is_refused_and_metadata_keeps_the_first` | 1 |
| P02-AC4 | `app::tests::p02_ac4_fault_429_namespace_answers_429_on_every_route` | 1 |
| P02-AC5 | `app::tests::p02_ac5_fixed_latency_sets_the_query_p50` (tokio's paused clock); `tests/mocks.rs::p02_ac5_mock_latency_sets_the_query_p50_in_the_container` (real clock) | 1, Docker |
| P02-AC6 | `tests/mocks.rs::p02_ac6_minifugu_returns_the_rows_the_client_wrote` | Docker |
| P02-AC7 | `xtask` `e2e::tests::p02_ac7_without_docker_e2e_fails_before_running_anything`; also run by hand with `DOCKER_HOST` pointing nowhere | 1 |

Beyond the criteria:

- every operation in `openapi.yml` is served
  (`routes::tests::every_operation_in_the_openapi_spec_is_served`), so moving
  the spec pin fails if turbopuffer added a route;
- every body schema compiles and rejects a wrong type;
- the encryption rules, filters, queries, writes and metadata each have unit
  tests; every route answers through the router;
- in Docker: a stock Envoy forwards to the mock and the recording shows
  Envoy's `x-request-id` and the credential; 429, 503, reset and 401 reach
  the client; Redpanda starts (`tests/capture.rs`).

Not tested in tier 1, by design: the mock's accept loop (`server.rs`), the
HTTP transport's success path and starting containers, because each needs a
socket or Docker. The Docker tier covers them. Coverage holds the 85% floor
for both crates without them.
