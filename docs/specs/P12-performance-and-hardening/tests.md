# P12 test plan

Tier 1 (`cargo xtask ci`): the replayer's stop deadline and commit modes
with the in-memory source and paused time; the bridge's refused-setting
error; the xtask record readers and judges (sweep, soak, release dry run,
prove filter) on fixture records; the new `xtask secrets` rule on fixture
sources.

Docker tiers:

- `cargo xtask e2e scale [--backend extproc]`: the sweep, the cold-start
  storm and the soak with its resolver outage. Each writes a record under
  `target/perf/`; the P12 gate judges the module's.
- `cargo xtask e2e --prove`: every tier's `prove_*` tests.
- `cargo xtask e2e docs`: every `deploy/` file the guide links, loaded in
  Envoy, with a request through it.
- `cargo xtask release --dry-run`: the artifacts for the host's
  architecture, their checksums, and the module loaded in stock Envoy.

| Criterion | Test |
| --- | --- |
| P12-AC1 | `tests/scale.rs` `p12_ac1_the_concurrency_sweep_is_recorded`, judged by the gate's `Check::Sweep` (`xtask/src/perf.rs`) |
| P12-AC2 | `tests/scale.rs` `p12_ac2_ac3_a_soak_with_a_resolver_outage_is_recorded`, judged by `Check::Soak` |
| P12-AC3 | the same soak: cached tenants' errors and new tenants' 503s outside the outage are both recorded and must be zero |
| P12-AC4 | `xtask/src/e2e.rs` `p12_ac4_prove_mode_runs_every_prove_test_and_fails_on_none_run`, and the `prove_*` tests in each tier |
| P12-AC5 | `tests/docs.rs` `p12_ac5_every_guide_config_loads_in_envoy_and_serves_a_request` |
| P12-AC6 | `xtask/src/release.rs` `p12_ac6_the_dry_run_checks_artifacts_checksums_and_the_module_loading`; the tag-triggered workflow runs the same steps |

The cold-start storm (1,000 concurrent requests for one new tenant, exactly
one resolver call) is `tests/scale.rs` `cold_start_storm_calls_the_resolver_once`,
judged by the record's `resolver_calls` against `COLD_STORM_RESOLVER_CALLS`.
