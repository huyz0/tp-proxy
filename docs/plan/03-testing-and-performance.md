# Testing and performance

There is no turbopuffer account in development, so every test runs against
minifugu, our mock, or fakes. Real turbopuffer is a later smoke suite against the
BYOC deployment.

## Test tiers

| Tier | What | Where it runs | Gate |
| --- | --- | --- | --- |
| 1. Unit, sans-I/O | Pure crates with fakes (`FakeResolver`, `FakeClock`, `FakeActions`, `InMemoryProducer`), property tests (proptest), golden fixtures | `xtask ci`, every commit | 95% line coverage per pure crate, 85% for binaries |
| 2. Contract, minifugu | Requests through Envoy plus the module land in the physical namespace; isolation between tenants; injected CMEK key visible in `GET /v2/namespaces/{ns}/metadata` as `cmek.key_name`; a later write with a different key returns 400 | `xtask e2e`, every pull request | all pass |
| 3. Mock turbopuffer | Exact upstream headers (client credential gone, upstream credential present), the exact injected encryption object for all three grant cases including the context field minifugu rejects, faults (429, 5xx, slow, reset), fixed-latency responses for clean latency numbers | `xtask e2e`, every pull request | all pass |
| 4. Capture | Redpanda container; a failed write never published; no credential in any record; record headers complete; replay reproduces a namespace | `xtask e2e capture`, every pull request (P17) | all pass |
| 5. Envoy latency and scale | Stock `envoyproxy/envoy:v1.37.0` with the module; three-leg harness against the mock; concurrency sweep | `xtask perf`, nightly and on demand | budgets below |
| 6. Fuzz | `tpx-json` scanner and splicer, `tpx-route` classifier | `xtask fuzz` short run per pull request, long run nightly | no crash, no panic, round-trip invariants hold |
| 7. Real turbopuffer | Smoke suite against the BYOC deployment, one CMEK namespace per cloud | manual, later | not part of any gate |

## The mock turbopuffer (`tpx-mock-tpuf`)

- An axum server implementing every route in the route table with in-memory
  namespaces, typed from the OpenAPI spec (`openapi.yml` checked in under
  `crates/tpx-mock-tpuf/spec/` with its source commit recorded). Every request is
  validated against the spec; an invalid request fails the test that sent it.
- Encryption semantics: accepts `{"mode":"default"}` and
  `{"mode":"customer-managed","key_name":...,"<context_field>":{...}?}`; stores
  key and context on the first upsert; returns 400 if a later write changes either;
  exposes them in metadata.
- A recording endpoint (`GET /_mock/requests`) returns every request it received
  with headers, so tests assert exactly what reached "turbopuffer".
- Fault injection by namespace prefix, the same idea as pgprox's prefix-driven
  mock sidecar: `fault-429-*`, `fault-503-*`, `slow-<ms>-*`, `reset-*`.
- Fixed response latency (`MOCK_LATENCY_MS`) for perf runs.
- Unknown top-level write fields are **ignored**, matching real turbopuffer
  (minifugu rejects them, so it is the strict check and the mock is the lenient one).

## minifugu

No image is published, so `xtask images` builds `tpx-minifugu:0.2.2`
(`rust:<pinned>` then `cargo install minifugu --locked --version 0.2.2`, run with
`MINIFUGU_LISTEN=0.0.0.0:8787`). Tests that need the encryption context field run
against the mock; if we upstream a patch to minifugu adding it, the pin moves.

## The mock resolver (`tpx-mock-resolver`)

Answers over a Unix socket. Behaviour chosen by the `x-tenant` header value
prefix: `refuse-*` (PERMISSION_DENIED), `boom-*` (UNAVAILABLE), `slow-<ms>-*`,
`nokms-*` (grant without `kms`), `noctx-*` (key without context), `region-<r>-*`
(region `r`, P07), `noperm-*` (no permissions, P08), otherwise a
full grant with physical namespace `t_<tenant>__<logical>`, region `local`, and
`key_headers: ["x-tenant"]`. The logical namespace can change the answer, for
copy and branch sources (P08): `unmapped-*` is NOT_FOUND, `down-*` is
UNAVAILABLE, and `foreign-*` is a grant for tenant `foreign`. A call counter (`GET /_mock/calls` over a side
port) lets tests assert singleflight and cache behaviour.

## Performance budgets

Constants in `xtask/src/budgets.rs`. The first measurement in P07 and P08 sets
the instruction and allocation numbers; after that they only go down unless an
ADR says otherwise.

| Path | Measure | Budget |
| --- | --- | --- |
| Query, cache hit: classify, fingerprint, lookup, rewrite | instructions (iai-callgrind) | set in P07, target under 20,000 |
| Query, cache hit | heap allocations | set in P07, target under 10 |
| Write scan and splice | instructions per KiB of body | set in P04 (ADR 0022): 4,600 for number-heavy rows, 13,200 for string-heavy rows |
| Cache hit, end to end | added p50 over Envoy only, mock at fixed latency | under 0.3 ms |
| Cache hit, end to end | added p99 over Envoy only | under 1 ms |
| Cache miss | added p50 over Envoy only | resolver latency plus under 0.5 ms |
| CMEK write, 1 MiB body | added p50 over the same write without CMEK | under 0.5 ms |
| Capture on | write p50 with capture vs without | within 2 ms (was 0.2 ms for the mirror, before P13; `CAPTURE_ADDED_P50_US`, ADR 0031) |
| Cold-start storm, 1,000 concurrent requests, one tenant | resolver calls | exactly 1 |
| Concurrency sweep c = 1, 8, 32, 128 | tail amplification p99 / p50 | under 5 |

Latency budgets are judged by `tpx-bench` on the three-leg harness, never by a
single wall-clock assertion in tier 1.

## Security checks

| Property | Check |
| --- | --- |
| No credential or key header value in any log | `xtask secrets` static check plus the e2e log scan over Envoy, resolver, bridge and replayer logs, with a positive control |
| No credential in any Kafka record | e2e consumes every record of the capture tests and searches headers and value for the test API key and client token |
| Tenant isolation | for every route, tenant A cannot read, write, list, copy from, branch from, or delete tenant B's namespace |
| Client cannot choose its key | a client `encryption` field is refused for every grant case |
| Prove mode | each property above is broken on purpose once (`xtask e2e --prove`, on every pull request since P17) and its check must fail |
