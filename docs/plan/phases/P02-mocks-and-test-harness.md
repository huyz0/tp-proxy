# P02: Mock turbopuffer, minifugu image, Docker test harness

**Goal.** Everything later phases test against, built before the product code.

**Depends on.** P00. **Unblocks.** P07 onward. Can run in parallel with P01, P03 to P06.

## Scope

- `tpx-mock-tpuf` as described in [../03-testing-and-performance.md](../03-testing-and-performance.md):
  all routes, OpenAPI validation, encryption semantics with a configurable context
  field, recording endpoint, prefix-driven faults, fixed latency.
- `xtask images minifugu` builds `tpx-minifugu:0.2.2`.
- `tpx-testkit`: Docker helpers (the `docker` CLI; amended in P02, see the spec) to start Envoy (with a given bootstrap and
  optional module image), minifugu, the mock, Redpanda, and to wait for readiness;
  a turbopuffer test client (thin reqwest wrapper) used by e2e tests.
- Amended in P02: `FakeClock`, `FakeActions` and `InMemoryProducer` were listed
  here, but each fakes a trait a later phase defines, so each lands with its
  trait: `FakeClock` beside `Clock` in P03.2, `FakeActions` in P07.1,
  `InMemoryProducer` beside the `Producer` trait in P09.4.
- `xtask e2e` runs `#[ignore]`d Docker tests by tier.
- `deploy/compose/docker-compose.yml` for running the stack by hand.

## Tasks

| ID | Task |
| --- | --- |
| P02.1 | Check in `openapi.yml` with its source commit; generate or hand-write request and response types for the routes in scope |
| P02.2 | Mock: namespaces, writes (rows, columns, patches, deletes), queries (filter and rank by id only; no vector math needed), metadata, schema, list, delete |
| P02.3 | Mock: encryption semantics and the context field |
| P02.4 | Mock: recording endpoint, faults, latency |
| P02.5 | minifugu image and a smoke test |
| P02.6 | testkit container helpers and the test client |
| P02.7 | `xtask e2e` and the compose file |

## Acceptance criteria

- **P02-AC1** Given the mock, when a write with an unknown top-level field arrives, then it succeeds (lenient like turbopuffer); given minifugu, then 400 `unsupported write field` (amended in P02: minifugu 0.2.2 answers 400, not 422).
- **P02-AC2** Given a request that violates the OpenAPI schema, when it reaches the mock, then the mock answers 400 with `spec_violation` and records it.
- **P02-AC3** Given a first write with key K and context C, when a second write sends key K2 or context C2, then the mock answers 400; metadata shows K and C.
- **P02-AC4** Given namespace `fault-429-x`, when any request targets it, then the mock answers 429.
- **P02-AC5** Given `MOCK_LATENCY_MS=5`, when 100 queries run, then p50 is between 5 and 6 ms. Amended in P02: measured against an interleaved latency-0 mock, since other containers starting in the same tier add host-side jitter (see the spec).
- **P02-AC6** Given the minifugu image, when the test client writes and queries a namespace, then the rows come back.
- **P02-AC7** Given `xtask e2e`, when Docker is absent, then it exits non-zero with a clear message rather than passing vacuously.

## Gate

`cargo xtask gate P02`: `ci` passes, mock coverage at least 85%, `xtask e2e mocks` passes, criteria traced.
