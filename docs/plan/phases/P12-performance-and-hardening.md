# P12: Performance, scale, fuzzing, security, docs, release

**Goal.** Prove the latency requirement under load, close the security
properties with prove mode, write the user guide, and cut v0.1.0.

**Depends on.** P10, P11.

## Scope

- Concurrency sweep (c = 1, 8, 32, 128) and a 30-minute soak with mixed reads,
  writes and capture, on both backends; record results under `docs/product/perf/`.
- Cold-start storm and resolver-outage drills (stale serving, recovery).
- Long fuzz runs for `tpx-json` and `tpx-route`; `xtask mutants` (cargo-mutants)
  on the pure crates as a nightly job, survivors triaged.
- Full security pass: e2e log and Kafka scans with positive controls for every
  secret, prove mode for every property in
  [../03-testing-and-performance.md](../03-testing-and-performance.md),
  `cargo deny` and `cargo audit` in CI, quality-reviewer pass over the whole tree.
- User guide under `docs/guide/`: deploying the module, writing a resolver
  (contract, `key_headers` rules, examples), Envoy configs for one and many regions,
  enabling capture, running a replay, operations and metrics. Every config in the
  guide is a file under `deploy/` that an e2e test loads.
- Release workflow: tag `v*` builds the module `.so` for linux x86_64 and aarch64
  against Envoy v1.37.0, the binaries (`tpx-extproc`, `tpx-bridge`, `tpx-replay`,
  `tpx-mock-resolver`), and container images; checksums; changelog.
- Real turbopuffer smoke suite (`xtask smoke --real`), documented, run manually
  against the BYOC deployment when available.

## Tasks

| ID | Task |
| --- | --- |
| P12.1 | Concurrency sweep and soak harness, results document |
| P12.2 | Outage and storm drills |
| P12.3 | Long fuzz and nightly mutants workflow |
| P12.4 | Security pass and prove mode for all properties |
| P12.5 | User guide with tested configs |
| P12.6 | Release workflow and v0.1.0 |
| P12.7 | Real turbopuffer smoke suite (not gated) |

## Acceptance criteria

- **P12-AC1** Given the concurrency sweep on the module, when judged, then cache-hit added p99 is under 1 ms at every level and tail amplification is under 5 (at a quarter of saturated throughput, request-interleaved, best of three per level: ADR 0029).
- **P12-AC2** Given a 30-minute soak, when it ends, then error rate is zero apart from injected faults, memory is flat (under 5% growth after warm-up), and capture gap metrics are zero.
- **P12-AC3** Given the resolver stopped for 2 minutes during the soak, when it returns, then cached tenants saw no errors and new tenants got 503 only during the outage.
- **P12-AC4** Given `xtask e2e --prove`, when run, then every security check fails on its deliberately broken case and passes otherwise.
- **P12-AC5** Given every config file referenced by the guide, when the docs test runs, then each loads in Envoy and serves a request.
- **P12-AC6** Given a `v0.1.0` tag, when the release workflow runs, then artifacts and checksums are attached and the module loads in a stock Envoy v1.37.0 container.

## Gate

`cargo xtask gate P12`: all previous gates pass, perf results recorded within budgets, prove mode passes, guide configs tested, release dry run succeeds.
