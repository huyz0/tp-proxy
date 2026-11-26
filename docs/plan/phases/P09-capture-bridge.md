# P09: Capture bridge

**Goal.** Every successful mutation is published to Kafka exactly as turbopuffer
applied it, with no added client latency, no failed write ever published, and no
credential ever captured.

**Depends on.** P08 (and ADRs 0018 and 0019 from P01). **Unblocks.** P10.

> **Since P13** captured writes stream to the bridge and wait for their
> record ([ADR 0031](../../decisions/0031-captured-writes-wait-for-the-bridge.md));
> the mirror, the access log join and the 0.2 ms budget below describe P09
> as built, not the code today, whose budget is 2 ms. The optional record
> encryption was not built and waits
> ([ADR 0028](../../decisions/0028-durability-level-2-and-record-encryption-wait.md)).

## Scope

- Envoy config: `request_mirror_policies` to the `tpx-bridge` cluster on mutating
  routes only; gRPC access log (`envoy.access_loggers.http_grpc`) to the bridge
  with request id, status, `x-tpx-*` headers and upstream timing.
- `tpx-bridge` binary:
  - HTTP receiver (hyper, HTTP/1.1 and HTTP/2, chunked bodies) for mirrors;
    strips `authorization` and configured credential headers on receipt as a second guard.
  - Access-log gRPC receiver.
  - Join by request id with a pending table bounded by count and age; on 2xx
    outcome publish, on other outcomes drop and count, on timeout send to a
    dead-letter topic with reason.
  - Local spool: append-only segment files with fsync per batch, so a bridge
    restart does not lose joined records that were not yet acknowledged by Kafka.
  - Kafka producer behind a `Producer` trait: `rdkafka` with idempotence and
    `acks=all`; key = physical namespace; headers per the capture record table.
  - Claim-check: bodies over the inline cap (default 8 MiB) go to an `ObjectStore`
    trait (local filesystem for tests; S3 and GCS implementations) and the record
    carries the URL and SHA-256.
  - Optional, off by default: encrypt record values with a per-tenant data key from
    the tenant's KMS key and context (only if Kafka must be covered by BYOK); this
    lives in the bridge, never the module.
  - Gap detection: counts of outcomes seen versus records published per route,
    exported as metrics; an alert threshold in config.
  - All time through the injected clock; spool and producer behind traits for tests.
- Durability levels 1 and 2 from the design, with level 2 (pause the write until
  the bridge has spooled the mirror) behind a per-route config switch, and level 1
  the default.

## Tasks

| ID | Task |
| --- | --- |
| P09.1 | Record envelope type and header encoding, golden tests |
| P09.2 | Join table with fakes: 2xx publish, non-2xx drop, timeout dead-letter |
| P09.3 | Spool with crash-recovery tests |
| P09.4 | `rdkafka` producer and claim-check store, and `InMemoryProducer` in `tpx-testkit` (moved here from P02) |
| P09.5 | HTTP and access-log receivers |
| P09.6 | Envoy capture config and e2e with Redpanda |
| P09.7 | Gap metrics, optional record encryption, durability level 2 |

## Acceptance criteria

- **P09-AC1** Given a successful write, when captured, then exactly one record appears with key = physical namespace, the forwarded body (without the injected `encryption`, ADR 0032 amends this), and every header in the capture record table.
- **P09-AC2** Given a write that turbopuffer rejects (mock `fault-429-*`, or a failed `upsert_condition`), when captured, then no record is published and the drop is counted.
- **P09-AC3** Given any captured record, when searched, then neither the upstream API key, the client token, nor `source_api_key` appears in headers or value.
- **P09-AC4** Given 1,000 sequential writes to one namespace from one client, when consumed, then records are in the same order.
- **P09-AC5** Given a bridge killed after spooling and before Kafka acknowledged, when restarted, then the records are published once (idempotent producer) and none are lost.
- **P09-AC6** Given a 20 MiB write, when captured, then the record has a claim-check URL whose object matches the SHA-256.
- **P09-AC7** Given capture enabled, when the three-leg harness measures writes, then p50 is within 0.2 ms of capture disabled.
- **P09-AC8** Given a mirror whose outcome never arrives, when the join timeout passes, then the record goes to the dead-letter topic with reason `no_outcome`.

## Gate

`cargo xtask gate P09`: `ci` passes, 85% coverage for `tpx-bridge`, `xtask e2e capture` passes with Redpanda, budgets met, prove mode shows the credential check catches a deliberately leaked header, criteria traced.
