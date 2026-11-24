# P08 test plan

Tier 1 (`cargo xtask ci`): the brain through `FakeActions` (with its body
buffers), `FakeSpawner`, `FakeResolver` and `FakeClock`; every body is also
split at every byte or at random cuts so chunk boundaries cannot matter.
Docker tiers (`cargo xtask e2e write` and `cargo xtask e2e isolation`): the module image, the mock resolver,
minifugu (region `local`) and the mock (region `b`).

| Criterion | Test |
| --- | --- |
| P08-AC1 | `tests/write.rs` `p08_ac1_the_mock_receives_the_key_and_context_and_the_rows_unchanged`; tier 1, `filter::body_tests::the_member_goes_in_first_and_the_rows_pass_unchanged_at_every_split` and `encryption::tests` (byte-exact member) |
| P08-AC2 | `tests/write.rs` `p08_ac2_a_key_without_context_reaches_minifugu_and_the_mock_without_the_field`; tier 1, `filter::body_tests::an_empty_context_has_no_context_field` |
| P08-AC3 | `tests/write.rs` `p08_ac3_without_kms_the_upstream_body_is_byte_identical` (the mock's `body_text`); tier 1, `filter::body_tests::without_kms_the_body_is_untouched_and_never_copied` |
| P08-AC4 | `tests/write.rs` `p08_ac4_a_client_encryption_is_400_for_every_grant_case`; tier 1, `filter::body_tests::a_client_encryption_is_400_for_every_grant_case` |
| P08-AC5 | `tests/isolation.rs` `p08_ac5_copy_and_branch_stay_inside_the_tenant`; tier 1, `filter::source_tests::p08_ac5_a_copy_source_maps_to_the_tenants_namespace_at_every_split` and the other `source_tests` (another tenant, unmapped, invalid, no permission, resolver down) |
| P08-AC7 | tier 1, `filter::body_tests::p08_ac7_a_compressed_write_is_415_and_identity_is_not_compressed`; e2e in `tests/write.rs` |
| P08-AC6 | `tests/write.rs` `p08_ac6_a_256_mib_write_streams_through_in_bounded_memory` (Envoy `/memory` sampled every 10 ms while the body streams); `tests/write.rs` `a_body_sent_during_a_slow_resolve_is_injected_on_resume` covers the body held during a pause |
| P08-AC9 | `tests/write.rs` `p08_ac9_the_latency_cmek_adds_to_a_1_mib_write_is_recorded` writes `target/perf/cmek-write.json`; `cargo xtask gate P08` judges it against `CMEK_WRITE_ADDED_P50_US`. Tier 1, the `filter_write_1kib_cmek`, `filter_write_1kib` and `filter_write_fixture` instruction cases |
| P08-AC8 | `tests/isolation.rs` `p08_ac8_a_delete_without_permission_is_403_and_never_upstream`; tier 1, `filter::tests::a_route_the_grant_does_not_permit_is_403` (P07) |

In the `isolation` tier, `p08_ac5_copy_and_branch_stay_inside_the_tenant`
covers copy, branch, another tenant, unmapped, a path-like name, `source_api_key`
never upstream; the tier also holds `an_async_copy_maps_its_source_and_sets_dest_encryption`,
and `prove_the_encryption_and_isolation_checks_fail_without_the_module`,
which runs the AC4 and AC5 checks with the module bypassed and requires
them to fail.

Benches (`cargo xtask bench`): the P04 scan budgets (`scan_vectors_per_kib`,
`scan_text_per_kib`, `scan_body_1kib_insert`) still hold after the
scanner's suspension change, and the filter's 1 KiB write is recorded with
and without a key.
