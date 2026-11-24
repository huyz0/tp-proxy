# P07 test plan

Tier 1 (`cargo xtask ci`): the brain through `FakeActions`, `FakeSpawner`,
`FakeResolver` (testkit) and `FakeClock`; a resolve finishes when the test
runs the spawner. No socket, no real sleep. Docker tiers (`cargo xtask e2e
read`, `perf`): the module image, minifugu, the mock and the mock resolver.

| Criterion | Test |
| --- | --- |
| P07-AC1 | `tests/read.rs` `p07_ac1_a_query_reaches_the_physical_namespace_and_returns_its_rows`; tier 1, `filter::tests` (rewrite on hit and miss) |
| P07-AC2 | `tests/read.rs` `p07_ac2_upstream_sees_the_tenant_key_and_never_the_client_token`; tier 1, `filter::cred_tests` |
| P07-AC3 | `tests/read.rs` `p07_ac3_tenants_are_isolated_on_query_and_list`; tier 1, `response::tests` (list mapping) |
| P07-AC4 | `tests/read.rs` `p07_ac4_an_unknown_route_is_404_and_never_reaches_upstream` |
| P07-AC5 | `tests/read.rs` `p07_ac5_refused_is_403_and_an_unavailable_resolver_is_503`; tier 1, `filter::tests::a_refusal_is_403_and_cached_and_an_outage_is_503` |
| P07-AC6 | `tests/perf.rs` `p07_ac6_a_slow_resolve_never_blocks_the_worker` (ADR 0024); tier 1, `filter::tests::a_miss_pauses_resolves_off_the_worker_then_rewrites_and_continues` |
| P07-AC7 | `tests/read.rs` `p07_ac7_region_b_reaches_cluster_b_and_local_does_not` |
| P07-AC8 | `tpx-filter/tests/alloc.rs` `p07_ac8_a_hit_allocates_within_its_budget` (allocations); instructions: the `filter_query_hit` bench case, judged by the P07 gate (ADR 0025) |
| P07-AC9 | `tests/perf.rs` `p07_ac9_a_10_mib_response_streams_through_unbuffered` |

The Docker tests live in `crates/tpx-testkit/tests/` and share
`tests/stack/mod.rs`, which starts the module Envoy, the mock resolver,
minifugu (region `local`) and the mock (region `b`) on one network.
`tests/read.rs` also sends every header-only route
(`every_header_only_route_reaches_its_physical_namespace`), and
`tests/read.rs` `module_metrics_reach_prometheus_with_bounded_labels` reads
the module's counters from Envoy's Prometheus endpoint and checks the
decision header, and `tests/perf.rs` records the three-leg latency of a cache hit to
`target/perf/three-leg.json`.
