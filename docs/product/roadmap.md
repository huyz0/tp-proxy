# Roadmap

One phase per thread. Each phase file in [docs/plan/phases/](../plan/phases/)
states its scope, tasks, acceptance criteria and gate. A phase is done when
`cargo xtask gate <phase>` passes, every criterion is traced to a test, and its
row here and in [docs/plan/README.md](../plan/README.md) says so, in the same
pull request.

| Phase | Title | Depends on | Status |
| --- | --- | --- | --- |
| [P00](../plan/phases/P00-harness-and-skeleton.md) | Harness and workspace skeleton | none | in progress |
| [P01](../plan/phases/P01-envoy-spike.md) | Envoy SDK spike: async resume, upstream-only credential, mirror headers | P00 | not started |
| [P02](../plan/phases/P02-mocks-and-test-harness.md) | Mock turbopuffer, minifugu image, Docker test harness | P00 | not started |
| [P03](../plan/phases/P03-core-and-routing.md) | Core types, route classifier, namespace rewrite | P00 | not started |
| [P04](../plan/phases/P04-json-scanner.md) | Streaming top-level JSON scanner and splicer | P03 | not started |
| [P05](../plan/phases/P05-resolver-contract.md) | Resolver contract, mock resolver, client | P03 | not started |
| [P06](../plan/phases/P06-cache.md) | Fingerprint and grant cache | P05 | not started |
| [P07](../plan/phases/P07-filter-and-module-routing.md) | Filter brain and dynamic module: read routes end to end | P01, P02, P06 | not started |
| [P08](../plan/phases/P08-writes-and-cmek.md) | Writes: CMEK and context injection, copy and branch authorization | P04, P07 | not started |
| [P09](../plan/phases/P09-capture-bridge.md) | Capture bridge: mirror, outcome join, spool, Kafka | P08 | not started |
| [P10](../plan/phases/P10-replay.md) | Replayer | P09 | not started |
| [P11](../plan/phases/P11-extproc-backend.md) | ext_proc backend | P08 | not started |
| [P12](../plan/phases/P12-performance-and-hardening.md) | Performance, scale, fuzzing, security, docs, release | P10, P11 | not started |

## Adding a phase's gate

Each phase adds its row to `GATES` in `xtask/src/gates.rs` in its own pull
request. Until then `cargo xtask gate <phase>` fails, so a phase cannot be
reported done against an empty gate.
