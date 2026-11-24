# P06 test plan

Everything is tier 1 and runs in `cargo xtask ci`. Time is a `FakeClock`;
resolves go through `FakeResolver` (testkit) or a gated test resolver, under
Tokio's paused clock where a resolve must wait. No socket, no real sleep.

| Criterion | Test |
| --- | --- |
| P06-AC1 | `flight::tests::p06_ac1_a_thousand_concurrent_misses_cost_one_resolve` |
| P06-AC2 | `flight::tests::p06_ac2_a_dropped_leader_hands_over_and_no_follower_hangs` |
| P06-AC3 | `fingerprint::tests::p06_ac3_named_headers_change_the_fingerprint_and_others_do_not` |
| P06-AC4 | `refresh::tests::p06_ac4_a_stale_grant_is_served_and_exactly_one_refresh_starts` |
| P06-AC5 | `refresh::tests::p06_ac5_an_outage_serves_stale_until_stale_until_then_unavailable` |
| P06-AC6 | `negative::tests::p06_ac6_a_refusal_is_remembered_for_five_seconds_and_unavailability_never` |
| P06-AC7 | `shard::tests::p06_ac7_a_full_shard_evicts_the_least_recently_used_and_stores`; through the cache, `cache::tests::p06_ac7_a_full_cache_evicts_and_stores_the_new_entry` |
| P06-AC8 | `tests/alloc.rs` `p06_ac8_a_hit_allocates_nothing` (own binary, counting allocator) |
