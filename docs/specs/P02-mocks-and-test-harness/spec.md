# P02 spec: mock turbopuffer, minifugu image, Docker test harness

Source: [docs/plan/phases/P02-mocks-and-test-harness.md](../../plan/phases/P02-mocks-and-test-harness.md).

## Problem

Every phase from P07 on proves behaviour by sending requests through Envoy and
checking what reached "turbopuffer". There is no turbopuffer account in
development, so without a strict emulator (minifugu), a lenient recording mock,
and helpers that start them in Docker, each later phase would invent its own
harness, and none of them would agree on what turbopuffer does.

## Scope

In:

- `tpx-mock-tpuf`: every route in the route table, in-memory namespaces,
  request bodies validated against the checked-in `openapi.yml`, encryption
  semantics with a configurable context field, `GET /_mock/requests`,
  prefix-driven faults, fixed latency (`MOCK_LATENCY_MS`).
- `xtask images minifugu` (`tpx-minifugu:0.2.2`) and `xtask images mock-tpuf`
  (`tpx-mock-tpuf:dev`).
- `tpx-testkit`: container helpers for Envoy (bootstrap plus optional module
  image), minifugu, the mock and Redpanda, with readiness waits, and
  `TpufClient`, a thin reqwest client for the turbopuffer API.
- `xtask e2e [tier]`, which refuses to pass without Docker, and the CI job that
  runs it.
- `deploy/compose/docker-compose.yml`.

Out:

- `FakeClock`, `FakeActions` and `InMemoryProducer`. The plan listed them here,
  but each fakes a trait another phase defines: `Clock` (P03.2, which already
  ships `FakeClock` beside it in `tpx-core`), `EnvoyActions` (P07.1) and the
  bridge `Producer` (P09). A fake written before its trait is a guess at a
  contract, so each lands with its trait. The phase files are amended.
- Vector and full-text ranking in the mock. Queries rank by `id` or by an
  attribute; any other `rank_by` falls back to `id` ascending.
- Conditional writes (`upsert_condition`, `patch_condition`,
  `delete_condition`) and `group_by`: the mock answers 400
  `mock_unsupported` rather than ignore them silently.

## Acceptance criteria

- **P02-AC1** Given the mock, when a write with an unknown top-level field arrives, then it succeeds (lenient like turbopuffer); given minifugu, then 400 `unsupported write field`.
- **P02-AC2** Given a request that violates the OpenAPI schema, when it reaches the mock, then the mock answers 400 with `spec_violation` and records it.
- **P02-AC3** Given a first write with key K and context C, when a second write sends key K2 or context C2, then the mock answers 400; metadata shows K and C.
- **P02-AC4** Given namespace `fault-429-x`, when any request targets it, then the mock answers 429.
- **P02-AC5** Given `MOCK_LATENCY_MS=5`, when 100 queries run interleaved with 100 against a latency-0 mock, then p50 is at least 5 ms and exceeds the latency-0 p50 by 4.5 to 6 ms.
- **P02-AC6** Given the minifugu image, when the test client writes and queries a namespace, then the rows come back.
- **P02-AC7** Given `xtask e2e`, when Docker is absent, then it exits non-zero with a clear message rather than passing vacuously.

## Decisions made while building

- Validation runs the real `openapi.yml` through a JSON Schema 2020-12
  validator (OpenAPI 3.1 schemas are JSON Schema), so the mock checks what the
  spec says rather than a hand-copied subset of it. The spec does not close
  `Write`, which is why unknown top-level fields pass (P02-AC1).
- The spec now carries `encryption_context` in `Encryption`. The mock's
  context field is still configurable (`MOCK_CONTEXT_FIELD`, default
  `encryption_context`), matching the filter config (ADR 0008).
- The mock image is a static musl binary on `scratch`, built on the host, so
  building it needs no network inside Docker. minifugu needs Rust 1.98, newer
  than the pinned toolchain, so its image is built inside `rust:1.98.0`.
- Base images, stock Envoy included, come from `mirror.gcr.io`, Google's
  Docker Hub mirror, because anonymous Docker Hub pulls hit rate limits on
  shared runners.

- The phase file said minifugu answers an unknown write field with 422.
  minifugu 0.2.2 answers 400 `unsupported write field <name>`, checked
  against the built image, so P02-AC1 says 400. The point of the criterion,
  strict minifugu against lenient mock, is unchanged.
- The mock's fixed latency waits on a blocking-pool thread, not tokio's
  timer: tokio's timer rounds up to the next millisecond, which put the
  measured p50 at 6.9 ms for `MOCK_LATENCY_MS=5`. On a thread it lands just
  above 5 ms. Tier 1 switches to tokio's timer so it can pause the clock.
- The testkit drives the `docker` CLI rather than testcontainers, which
  pulls in an unmaintained tar crate (RUSTSEC-2026-0440) that `cargo deny`
  refuses. Each container is named `<network>-<alias>` and reached by that
  name; every test makes its own network, so tests run in parallel.
- The P02 log scan: the Envoy test searches Envoy's and the mock's logs for
  the API key with `assert_absent`, and its positive control finds the key in
  the mock's recording. P07 adds the client token and CMEK key name, P09 the
  Kafka records.
- Like turbopuffer and minifugu, the mock answers 401 to a request without
  `Authorization: Bearer <key>`. It does not check which key: that is each
  test's assertion, made on the recording.

## Open questions

None blocking.
