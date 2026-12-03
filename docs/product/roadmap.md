# Roadmap

One phase per thread. Each phase file in [docs/plan/phases/](../plan/phases/)
states its scope, tasks, acceptance criteria and gate. A phase is done when
`cargo xtask gate <phase>` passes, every criterion is traced to a test, and its
row here and in [docs/plan/README.md](../plan/README.md) says so, in the same
pull request.

| Phase | Title | Depends on | Status |
| --- | --- | --- | --- |
| [P00](../plan/phases/P00-harness-and-skeleton.md) | Harness and workspace skeleton | none | done |
| [P01](../plan/phases/P01-envoy-spike.md) | Envoy SDK spike: async resume, upstream-only credential, mirror headers | P00 | done |
| [P02](../plan/phases/P02-mocks-and-test-harness.md) | Mock turbopuffer, minifugu image, Docker test harness | P00 | done |
| [P03](../plan/phases/P03-core-and-routing.md) | Core types, route classifier, namespace rewrite | P00 | done |
| [P04](../plan/phases/P04-json-scanner.md) | Streaming top-level JSON scanner and splicer | P03 | done |
| [P05](../plan/phases/P05-resolver-contract.md) | Resolver contract, mock resolver, client | P03 | done |
| [P06](../plan/phases/P06-cache.md) | Fingerprint and grant cache | P05 | done |
| [P07](../plan/phases/P07-filter-and-module-routing.md) | Filter brain and dynamic module: read routes end to end | P01, P02, P06 | done |
| [P08](../plan/phases/P08-writes-and-cmek.md) | Writes: CMEK and context injection, copy and branch authorization | P04, P07 | done |
| [P09](../plan/phases/P09-capture-bridge.md) | Capture bridge: mirror, outcome join, spool, Kafka | P08 | done |
| [P10](../plan/phases/P10-replay.md) | Replayer | P09 | done |
| [P11](../plan/phases/P11-extproc-backend.md) | ext_proc backend | P08 | done |
| [P12](../plan/phases/P12-performance-and-hardening.md) | Performance, scale, fuzzing, security, docs, release | P10, P11 | done, except P12-AC6 (the `v0.1.0` tag) and a run of the real-turbopuffer smoke suite, both waiting on Huy |
| [P13](../plan/phases/P13-capture-backpressure.md) | Capture backpressure: captured writes wait for the bridge | P12 | done |
| [P14](../plan/phases/P14-review-isolation-and-durability.md) | Review fixes: isolation and durability | P13 | done |
| [P15](../plan/phases/P15-apply.md) | Apply captured writes straight to turbopuffer | P10, P13 | done |
| [P16](../plan/phases/P16-review-capture-under-load.md) | Review fixes: capture under load | P14 | done |
| [P17](../plan/phases/P17-review-high-findings.md) | Review fixes: the remaining high findings | P16 | done |
| [P18](../plan/phases/P18-review-medium-and-low.md) | Review fixes: the medium and low findings | P17 | done |
| [P19](../plan/phases/P19-review-follow-ups.md) | Review follow-ups: contention, perf evidence, Docker tests | P18 | in progress |

## Adding a phase's gate

Each phase adds its row to `GATES` in `xtask/src/gates.rs` in its own pull
request. Until then `cargo xtask gate <phase>` fails, so a phase cannot be
reported done against an empty gate.
