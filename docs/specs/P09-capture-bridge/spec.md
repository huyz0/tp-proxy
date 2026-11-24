# P09 spec: capture bridge

Source: [docs/plan/phases/P09-capture-bridge.md](../../plan/phases/P09-capture-bridge.md).
Decisions: ADR 0011 (mirror and outcome join), 0012 and 0018 (the credential
never reaches the mirror or Kafka), 0019 (outcomes from the gRPC access log),
0026 (the capture record and the producer seam live in `tpx-core`).

## Problem

Every successful mutation must reach Kafka so P10 can replay it, without
slowing the write, without ever publishing a write turbopuffer refused, and
without a credential in any record. Before P09 nothing captures anything:
`tpx-bridge` is a placeholder that refuses to run, the module bootstrap has
no mirror and no access log, and nothing tells Envoy which requests mutate.

## Scope

In:

- `tpx-core::capture`: the capture record (key, headers, value), its header
  encoding and decoding, and the `Producer` seam. `InMemoryProducer` in
  `tpx-testkit`, in the same commit as the trait.
- `tpx-filter`: sets `x-tpx-route: <route>` on the routed request for the
  captured routes (`Route::is_captured`) only, so Envoy can match them.
- `tpx-bridge`, a library and a binary:
  - an HTTP receiver for mirrors (HTTP/1.1 and HTTP/2, chunked bodies) that
    keeps only the identity headers it names, so `authorization` and every
    other credential header are dropped on receipt;
  - an access-log receiver (`envoy.service.accesslog.v3`);
  - the join: per request id, bounded by count, bytes and age; a 2xx
    outcome publishes, any other outcome drops and counts, no outcome
    before the timeout dead-letters with reason `no_outcome`; records leave
    in mirror arrival order per physical namespace;
  - the spool: append-only segment files, fsync per batch, an acknowledged
    watermark, crash recovery;
  - the Kafka producer (`rdkafka`, idempotent, `acks=all`, key = physical
    namespace) and the claim-check store (`ObjectStore`: local filesystem,
    S3, GCS) for bodies over the inline cap (default 8 MiB);
  - metrics on an admin port: outcomes seen, published, dropped and
    dead-lettered by reason, spooled bytes, and the capture gap with an
    alert threshold from config.
- Envoy: on each region's captured route, `request_mirror_policies` to the
  `tpx_bridge` cluster; an `http_grpc` access log, filtered to captured
  routes, to the bridge with the `x-tpx-*` headers and never a credential.
- The `capture` Docker tier with Redpanda, the bridge image, and the
  latency record for AC7.

Out:

- Durability level 2 (the filter holds a write until the bridge has
  spooled it) and bridge-side encryption of record values with a tenant
  KMS key. See open questions; both are pending Huy's decision.
- Exactly-once across a bridge crash. See "Decisions".
- Replay (P10), ext_proc (P11).

## Acceptance criteria

`xtask trace` runs on every commit, so a criterion is declared (bold id) in
the commit that adds its test; until then it is marked pending.

- P09-AC1 (pending) Given a successful write, when captured, then exactly one record appears with key = physical namespace, the forwarded body including the injected `encryption`, and every header in the capture record table.
- P09-AC2 (pending) Given a write that turbopuffer rejects (mock `fault-429-*`, or a failed `upsert_condition`), when captured, then no record is published and the drop is counted.
- P09-AC3 (pending) Given any captured record, when searched, then neither the upstream API key, the client token, nor `source_api_key` appears in headers or value.
- P09-AC4 (pending) Given 1,000 sequential writes to one namespace from one client, when consumed, then records are in the same order.
- P09-AC5 (pending) Given a bridge killed after spooling and before Kafka acknowledged, when restarted, then the records are published once (idempotent producer) and none are lost.
- P09-AC6 (pending) Given a 20 MiB write, when captured, then the record has a claim-check URL whose object matches the SHA-256.
- P09-AC7 (pending) Given capture enabled, when the three-leg harness measures writes, then p50 is within 0.2 ms of capture disabled.
- P09-AC8 (pending) Given a mirror whose outcome never arrives, when the join timeout passes, then the record goes to the dead-letter topic with reason `no_outcome`.

## Decisions made while building

- **The record and the producer seam are `tpx-core` types (ADR 0027).**
  The replayer (P10) decodes what the bridge encodes, and both sit on the
  same layer, so neither may depend on the other. `InMemoryProducer` lives
  in `tpx-testkit` as the plan asks, which needs the trait below it.
- **Envoy learns which requests mutate from the filter.** The filter sets
  `x-tpx-route` on captured routes only (no cost on a query), and each
  region gets two routes: one matching `x-tpx-route` present, with the
  mirror policy, then the plain one. Matching methods and paths in Envoy
  would copy `tpx-route`'s table into YAML. The access log uses the same
  header as its filter, so the bridge sees outcomes of captured routes only.
- **Order is mirror arrival order per physical namespace.** A mirror takes
  its place in its namespace's queue when its headers arrive, and a record
  leaves only from the head: a later write that joined first waits for the
  head to publish, drop or time out. Sequential writes from one client
  start their mirrors in order, so this is their order.
- **Duplicate request ids are refused.** Two pending mirrors with one id
  cannot be told apart by the join, so the second is dead-lettered with
  reason `duplicate_request_id`.
- **At-least-once across a crash.** The idempotent producer removes
  duplicates within one producer session. A record Kafka acknowledged
  after the last watermark write but before a crash is sent again on
  restart; consumers drop repeats by `request-id`. AC5 covers what the plan
  asks: records spooled and not acknowledged are published after restart
  and none are lost.
- **A refused `upsert_condition` is a non-2xx from the mock.** Real
  turbopuffer answers 200 when a condition skips rows; that write is
  captured, and replay re-evaluates the condition on the target (P10).

## Open questions

- **Durability level 2 and record encryption.** Asked in the thread:
  defer both. Level 2 needs the filter to hold the whole write until the
  bridge answers, which breaks the streamed body path (ADR 0010) and the
  latency goal; record encryption needs real KMS clients that cannot be
  tested without accounts.
