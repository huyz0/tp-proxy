# P12 spec: performance, scale, fuzzing, security, docs, release

Source: [docs/plan/phases/P12-performance-and-hardening.md](../../plan/phases/P12-performance-and-hardening.md).
Budgets: [docs/plan/03-testing-and-performance.md](../../plan/03-testing-and-performance.md)
and `xtask/src/budgets.rs`. Decisions: ADR 0015 (thresholds are constants),
0024 (hit latency judged against a quiet control), 0029 (how the sweep and
soak are judged, with P12.1).

## Problem

P00 to P11 built the proxy and proved each property in isolation, one
request or one tier at a time. Nothing yet shows the latency requirement
holds under concurrent load, that a long run neither leaks nor drops
captured writes, that a resolver outage is survivable, or that every
security property's check can fail. There is no user guide and no release.

## Scope

In:

- A `scale` Docker tier: the concurrency sweep (c = 1, 8, 32, 128) on the
  module and on ext_proc, the cold-start storm, and the soak with mixed
  reads, CMEK writes and capture, with a resolver outage in its middle.
  Each writes a record under `target/perf/`; the gate judges the module's.
  Results are written up in `docs/product/perf/`.
- `xtask e2e --prove`: every tier's `prove_*` tests, each breaking one
  security property on purpose and asserting its check fails.
- Log scans over every component (Envoy, ext_proc, resolver, bridge,
  replayer) for every secret the stack holds, with positive controls.
- Carried-over hardening: the bridge no longer prints a refused Kafka
  setting's value; an `xtask secrets` rule against formatting ext_proc
  response protos; the replayer cancels in-flight retries after a stop
  deadline and commits periodically without blocking its loop.
- `xtask mutants` (cargo-mutants over the pure crates) and a nightly
  workflow running it and a long fuzz run; survivors triaged in
  `docs/product/mutants.md`.
- `cargo audit` in CI beside `cargo deny`.
- The user guide under `docs/guide/`, with every config it shows a file
  under `deploy/` that the `docs` tier loads in Envoy and sends a request
  through.
- The release workflow (tag `v*`), `xtask release --dry-run`, a changelog.
- `xtask smoke --real`, a manual suite against a real turbopuffer.

Out:

- Durability level 2 and Kafka-side record encryption (ADR 0028, waiting on
  Huy).
- Capture on the ext_proc backend: the soak runs ext_proc without capture.
- Tagging `v0.1.0`: the workflow and its dry run land here; the tag is
  pushed once Huy agrees, since a release is published outside the repo.

## Acceptance criteria

- **P12-AC1** Given the concurrency sweep on the module, when judged, then cache-hit added p99 is under 1 ms at every level and tail amplification is under 5 (judged at a quarter of saturated throughput, request-interleaved, best of three attempts per level: ADR 0029).
- **P12-AC2** Given a 30-minute soak, when it ends, then error rate is zero apart from injected faults, memory is flat (under 5% growth after warm-up), and capture gap metrics are zero.
- **P12-AC3** Given the resolver stopped for 2 minutes during the soak, when it returns, then cached tenants saw no errors and new tenants got 503 only during the outage.
- **P12-AC4** Given `xtask e2e --prove`, when run, then every security check fails on its deliberately broken case and passes otherwise.
- **P12-AC5** Given every config file referenced by the guide, when the docs test runs, then each loads in Envoy and serves a request.
- **P12-AC6** Given a `v0.1.0` tag, when the release workflow runs, then artifacts and checksums are attached and the module loads in a stock Envoy v1.37.0 container.

## Decisions

- **The sweep is judged below saturation, interleaved, best of three.**
  It records saturated throughput first (128 clients, closed loop), then
  at each level `c` paced clients share a quarter of that rate, every
  client alternating between Envoy alone and the module request by request.
  Added p99 is the module's p99 minus Envoy alone's; tail amplification is
  the module's p99 over its p50. Each level is measured three times and
  passes if one attempt is within both budgets (ADR 0029).
- **The soak's length is in the record, and the gate judges it.** The test
  reads `TPX_SOAK_SECONDS` (default 1,800) so a developer can run five
  minutes; the record carries the seconds it ran and the gate refuses one
  shorter than `SOAK_SECONDS`. No run can loosen a threshold; a short run
  just does not count.
- **Memory is the containers' anonymous memory.** Sampled every 10 s from
  each one's cgroup `memory.stat` (`rss`, or `anon` on cgroup v2) for
  Envoy (and the ext_proc service and the bridge); page cache, such as the
  bridge's spool, is not counted (ADR 0029, second amendment). The
  first sixth of the run is warm-up; growth is the last minute's mean over
  the first post-warm-up minute's.
- **The outage is the resolver container stopped for 120 s**, a third of
  the way in. Cached tenants keep querying and writing; a new tenant every
  second must get 503 until the resolver is back, then 200. A 503 counts
  as during the outage if it starts before the restarted resolver answers
  plus 5 s, the resolver client's reconnect backoff ceiling.
- **Prove mode is a naming rule.** A test named `prove_*` breaks its
  property and asserts the check fails. `xtask e2e --prove` runs every tier
  filtered to `prove_`, and a tier counts only if it ran at least one.
- **The docs tier serves real hostnames.** Guide configs name real
  turbopuffer hosts over TLS. The tier runs them unchanged: a TLS front
  answers under each host's name with a certificate from a CA made for the
  run, mounted as Envoy's CA bundle.
- **The release builds what the e2e tiers build.** The module `.so` comes
  from the same Dockerfile stage as the image; binaries are the same static
  musl builds. The dry run builds for the host's architecture, writes
  `SHA256SUMS`, and loads the `.so` in a stock Envoy v1.37.0 container that
  must serve a request.
