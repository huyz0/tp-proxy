# tp-proxy implementation plan

tp-proxy is a multi-tenant proxy for [turbopuffer](https://turbopuffer.com) built as
an extension of a stock Envoy. It maps a tenant's logical namespace to a physical
one, injects the tenant's customer-managed KMS key (CMEK) and encryption context
into writes, and captures mutating traffic to Kafka so it can be replayed into
other namespaces or clusters. Added latency must be as close to zero as Envoy
allows.

This directory is the plan. It is delivered **one phase per thread**: each file
in [phases/](phases/) is sized so one working session can take it from start to a
green, committed, pushed state, and states its own acceptance criteria and gate.

## Read in this order

1. [00-requirements.md](00-requirements.md): what was asked, every decision made
   so far, and why.
2. [01-architecture.md](01-architecture.md): components, request flow, contracts
   (resolver proto, capture record), error mapping, repository layout.
3. [02-harness.md](02-harness.md): the AI and spec-driven development harness,
   what is adopted from the reference repos and what is deliberately not.
4. [03-testing-and-performance.md](03-testing-and-performance.md): test tiers,
   mocks, performance budgets, and how each is enforced.
5. The phase you are working on, in [phases/](phases/).

## Phases

| Phase | Title | Depends on | Status |
| --- | --- | --- | --- |
| [P00](phases/P00-harness-and-skeleton.md) | Harness and workspace skeleton | none | done |
| [P01](phases/P01-envoy-spike.md) | Envoy SDK spike: async resume, upstream-only credential, mirror headers | P00 | done |
| [P02](phases/P02-mocks-and-test-harness.md) | Mock turbopuffer, minifugu image, Docker test harness | P00 | done |
| [P03](phases/P03-core-and-routing.md) | Core types, route classifier, namespace rewrite | P00 | done |
| [P04](phases/P04-json-scanner.md) | Streaming top-level JSON scanner and splicer | P03 | done |
| [P05](phases/P05-resolver-contract.md) | Resolver contract, mock resolver, client | P03 | done |
| [P06](phases/P06-cache.md) | Fingerprint and grant cache | P05 | done |
| [P07](phases/P07-filter-and-module-routing.md) | Filter brain and dynamic module: read routes end to end | P01, P02, P06 | done |
| [P08](phases/P08-writes-and-cmek.md) | Writes: CMEK and context injection, copy and branch authorization | P04, P07 | done |
| [P09](phases/P09-capture-bridge.md) | Capture bridge: mirror, outcome join, spool, Kafka | P08 | done |
| [P10](phases/P10-replay.md) | Replayer | P09 | done |
| [P11](phases/P11-extproc-backend.md) | ext_proc backend | P08 | done |
| [P12](phases/P12-performance-and-hardening.md) | Performance, scale, fuzzing, security, docs, release | P10, P11 | done, except P12-AC6 (the `v0.1.0` tag) and a run of the real-turbopuffer smoke suite, both waiting on Huy |
| [P13](phases/P13-capture-backpressure.md) | Capture backpressure: captured writes wait for the bridge | P12 | done |
| [P14](phases/P14-review-isolation-and-durability.md) | Review fixes: isolation and durability | P13 | done |
| [P15](phases/P15-apply.md) | Apply captured writes straight to turbopuffer | P10, P13 | done |
| [P16](phases/P16-review-capture-under-load.md) | Review fixes: capture under load | P14 | done |
| [P17](phases/P17-review-high-findings.md) | Review fixes: the remaining high findings | P16 | done |
| [P18](phases/P18-review-medium-and-low.md) | Review fixes: the medium and low findings | P17 | done |
| [P19](phases/P19-review-follow-ups.md) | Review follow-ups: contention, perf evidence, Docker tests | P18 | in progress |

P02 to P06 can run in parallel threads once P00 lands, because each works in its
own crate against contracts fixed in P00 and P03. P07 is the first integration
point.

## Rules every phase follows

- Work happens on a branch per phase (`phase/P0x-<slug>`), one commit per task,
  every commit green. The phase ends with a pull request to `main`.
- A phase is done when its **gate** (`cargo xtask gate P0x`) passes, its
  acceptance criteria each map to a named test, and its status row above is
  updated in the same pull request.
- If a phase discovers that this plan is wrong, it stops, says so in its thread,
  and amends the plan in its pull request. It never routes around the plan
  silently.
- The detail of how to work is in [02-harness.md](02-harness.md) and, once P00
  lands, in `AGENTS.md` and `docs/standards/behavior.md`.
