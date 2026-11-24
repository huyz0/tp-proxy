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
| P11-AC1 | pending (P11.4) |
| P11-AC2 | pending (P11.4) |
| P11-AC3 | pending (P11.4) |
| P11-AC4 | pending (P11.4) |
