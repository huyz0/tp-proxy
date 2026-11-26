# P15 test plan

Tier 1 (`cargo xtask ci`) only: the mock turbopuffer's router is driven in
process through a transport that calls it (`tpx_mock_tpuf::Mock`), the
resolver is `tpx_testkit::FakeResolver` (the mock resolver's prefix
table), claim checks use `object_store`'s in-memory store, and AC9 runs
the mock's own accept loop on a loopback port.

| Criterion | Test |
| --- | --- |
| P15-AC1 | `p15_ac1_a_write_lands_at_the_physical_namespace_with_the_key_and_member` |
| P15-AC2 | `p15_ac2_no_kms_inserts_nothing_and_an_empty_context_no_field` |
| P15-AC3 | `p15_ac3_a_captured_member_is_replaced_by_the_grants` |
| P15-AC4 | `p15_ac4_refusals_send_nothing_and_name_why` (refused, no permission, no endpoint, no key file, unmapped namespace, no identity, another tenant, and a cross-tenant apply allowed when asked), `p15_ac4_an_unavailable_resolver_is_retried` (paused time) |
| P15-AC5 | `p15_ac5_copies_are_skipped_unless_enabled_and_resolved_in_the_tenant` (a captured `t_old__src` remapped to `t_acme__src`; the source's resolve recorded with the record's identity and the target's `:path`) |
| P15-AC6 | `p15_ac6_driving_dedupes_keeps_order_and_checkpoints` (paused time; a 429 on one namespace's first write; the sink asserts every checkpoint against what has finished), `a_failure_under_stop_stays_open_and_skip_passes_it` |
| P15-AC7 | `p15_ac7_a_claim_checked_body_is_verified` |
| P15-AC8 | `p15_ac8_debug_shows_no_key_name_or_context` (a distinctive context value, and a rejection whose upstream text echoes the key name and context) |
| P15-AC9 | `p15_ac9_http_transport_applies_to_the_mock_on_a_socket` |

Also tier 1, untraced: `turbopuffer_is_retried_on_not_now_and_answered_otherwise` (429 with `retry-after`, 503, 502 exhausted, connection failures, a 400), `other_routes_conditions_and_records_that_cannot_be_applied`, `identity_headers_cannot_shadow_the_appliers_own`, `retry_after_is_read_the_body_capped_and_errors_name_no_key`, the moved replayer tests, and the credential, outcome and body source tests.
