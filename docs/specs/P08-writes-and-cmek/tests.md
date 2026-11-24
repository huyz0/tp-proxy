# P08 test plan

Tier 1 (`cargo xtask ci`): the brain through `FakeActions` (with its body
buffers), `FakeSpawner`, `FakeResolver` and `FakeClock`; every body is also
split at every byte or at random cuts so chunk boundaries cannot matter.
Docker tier (`cargo xtask e2e write`): the module image, the mock resolver,
minifugu (region `local`) and the mock (region `b`).

| Criterion | Test |
| --- | --- |
| P08-AC5 | tier 1, `filter::source_tests::p08_ac5_a_copy_source_maps_to_the_tenants_namespace_at_every_split` and the other `source_tests` (another tenant, unmapped, invalid, no permission, resolver down) |
| P08-AC7 | tier 1, `filter::body_tests::p08_ac7_a_compressed_write_is_415_and_identity_is_not_compressed`; e2e in `tests/write.rs` |
| P08-AC6 | `tests/write.rs` `p08_ac6_a_256_mib_write_streams_through_in_bounded_memory` (Envoy `/memory` sampled every 10 ms while the body streams); `tests/write.rs` `a_body_sent_during_a_slow_resolve_is_injected_on_resume` covers the body held during a pause |
