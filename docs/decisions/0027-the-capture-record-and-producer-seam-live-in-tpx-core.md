# 0027. The capture record and the producer seam live in `tpx-core`

Status: Accepted
Date: 2026-11-24
Plan task: P09.1 in [P09](../plan/phases/P09-capture-bridge.md). Serves [0011](0011-capture-uses-mirroring-and-an-outcome-join.md) and [0013](0013-replay-goes-back-through-the-proxy.md).

## Context

The capture record is a contract (docs/standards/contracts.md): the bridge
writes it in P09 and the replayer reads it in P10. Both are binaries on the
same layer (`xtask arch`), so neither may depend on the other. The plan also
puts `InMemoryProducer`, the fake of the bridge's Kafka seam, in
`tpx-testkit`, which sits below both binaries and so cannot see a trait
defined in `tpx-bridge`.

## Decision

- `tpx_core::capture` holds the record: `RecordMeta` with validated
  identifiers (`TenantId`, `LogicalNamespace`, `PhysicalNamespace`,
  `Region`, a captured `Route`), the value, the header names, the encoder
  (`CaptureRecord::headers`) and the decoder (`CaptureRecord::decode`),
  and RFC 3339 formatting of `captured-at`. `tpx-version` is `1`.
- The record's headers come only from those typed fields. Nothing copies a
  mirror header into a record, so the "never present" list holds by
  construction, and the e2e scan checks it.
- `tpx_core::capture` also holds the seam: `Producer::enqueue(topic,
  record) -> Result<Ack, ProduceError>`, where `Ack` is a boxed future that
  resolves on the broker's acknowledgement. Queueing is synchronous so
  that call order is delivery order per key; waiting is not.
- `tpx-testkit` gets `InMemoryProducer`; `tpx-bridge` gets the `rdkafka`
  implementation.

## Consequences

- `tpx-core` gains a module with no new dependency. It is not on the
  filter's path; the crates inside Envoy compile it and never call it.
- A change to the record's shape is a `tpx-core` change, so it needs the
  bridge, the replayer, the fake and an ADR in one commit, which is the
  rule contracts.md already states for the record.
- `Ack` boxes one future per record. The bridge is not on the request
  path, and a Kafka acknowledgement costs far more than an allocation.

## Alternatives rejected

**A new pure crate for the record.** Cleaner in name, but another layer
entry, coverage row and manifest for a few hundred lines that `tpx-core`
already has the types for.

**Define the record in `tpx-bridge` and have the replayer depend on the
bridge.** Breaks the layer rule and would link `rdkafka`'s producer into
the replayer for a decoder.

**Keep `InMemoryProducer` in `tpx-bridge`.** Allowed by testing.md (a fake
may live beside its trait), but P10 wants the same fake for its own tests,
and it cannot depend on the bridge.
