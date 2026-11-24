# P11 test plan

Tier 1 (`cargo xtask ci`): the stream over the real brain, a Tokio runtime,
`FakeResolver` and `FakeClock`, fed ext_proc messages and checked answer by
answer (`stream_tests.rs`); the service over in-memory gRPC connections
(`service_tests.rs`); the adapter, the message conversions, the metrics and
the command line on their own.

Docker tiers: `cargo xtask e2e read|write|isolation|perf --backend extproc`
run the P07 and P08 suites unchanged against stock Envoy, the ext_proc
filter and the `tpx-extproc` image; `cargo xtask e2e extproc` holds the
ext_proc-only checks.

| Criterion | Test |
| --- | --- |
| P11-AC1 | `xtask/src/e2e.rs` `p11_ac1_the_shared_tiers_run_on_the_extproc_backend` holds that `--backend extproc` runs every shared tier against the service image; the P11 gate runs `read`, `perf`, `write` and `isolation` on both backends |
| P11-AC2 | `tests/extproc.rs` `p11_ac2_a_crashed_service_fails_closed_and_the_next_request_after_restart_succeeds` |
| P11-AC3 | `tests/extproc.rs` `p11_ac3_region_b_reaches_cluster_b_through_ext_proc` |
| P11-AC4 | `tests/extproc.rs` `p11_ac4_a_256_mib_write_keeps_the_service_under_32_mib_above_baseline`, reading the service's peak resident set (`tpx_process_peak_resident_bytes`) |
