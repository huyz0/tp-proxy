# 0028. Durability level 2 and record encryption wait for a real need

Status: Accepted (confirmed by the owner, 2026-11-24); its level 2 deferral superseded by [0031](0031-captured-writes-wait-for-the-bridge.md) in P13
Date: 2026-11-24
Plan task: P09.7 in [P09](../plan/phases/P09-capture-bridge.md). Narrows its scope: P09 ships durability level 1 only, and no record encryption.

## Context

The P09 plan lists two options beside the capture bridge:

- **Durability level 2**: pause a captured write until the bridge has
  spooled its mirror, behind a per-route switch, so that no successful write
  can go uncaptured.
- **Record encryption**: encrypt each record's value with a per-tenant data
  key from the tenant's KMS key and context, off by default, for deployments
  that need BYOK to cover Kafka too. It would live in the bridge, never in
  the module.

Level 1, the default, is what P09 builds: Envoy mirrors captured writes
and logs their outcome, and the bridge joins and publishes without the
write ever waiting on it. What level 1 can lose is measured in two places.
A successful write whose outcome reached the bridge but whose record was
never built or never reached Kafka (a mirror that never finished, a full
spool, a record the brokers refuse) counts in `tpx_bridge_gap_total`, and
`tpx_bridge_gap_alert` turns 1 past `gap_alert_threshold`. A bridge Envoy
cannot reach at all sees neither the mirror nor the outcome, so it can
count nothing; that shows on Envoy's side, in the `tpx_bridge` cluster's
upstream failure stats (`upstream_cx_connect_fail`, `upstream_rq_5xx`) and
the gRPC access log's dropped-entry stats.

## Decision

Neither ships in P09. The question went to the owner, who was away; the
coordinator relayed to go ahead with level 1 only and record why here.
The owner later confirmed this choice.

- **Level 2 costs what the project exists to avoid.** To pause a write
  until the bridge has spooled it, the filter must hold the request until a
  second service answers: one more round trip and an fsync on every write
  (latency is a hard requirement, and P09-AC7 holds capture to 0.2 ms at
  p50). It also needs the whole body before forwarding, which undoes the
  streamed body path P08 built (ADR 0010), or a second channel from the
  filter to the bridge that the mirror cannot provide, since Envoy never
  waits for a mirror. And the bridge would become part of the write path:
  a bridge that is down would fail or delay writes rather than leave a gap.
- **Record encryption has nothing to test against.** It needs real AWS
  and GCP KMS clients in the bridge (data-key generation, envelope format,
  key caching and rotation). The dev setup has no cloud accounts, and a
  mocked KMS proves only the envelope. The records already hold no
  credential (P09-AC3), and topic-level encryption at rest is available in
  the brokers' own deployments.

## Keeping them easy to add

Nothing in P09 assumes they will never come:

- The record format has `tpx-version` (ADR 0027). An encrypted value must
  be a new version: v1 `CaptureRecord::decode` ignores headers it does not
  know, so a v1 consumer handed an encrypted value under version 1 would
  read ciphertext as a body. Under version 2, with headers naming the key
  and the wrapped data key, v1 consumers refuse the record rather than
  misread it.
- The bridge builds every record in one place,
  `tpx_bridge::record::build`; encryption is a step there, after the claim
  check, configured per tenant from the grant's `kms` fields the mirror
  would then need to carry (today it carries none, by design).
- Level 2 would be a filter setting per route plus a bridge endpoint that
  answers after the spool's fsync; the join, spool and producer need no
  change, because a level 2 write still arrives as a mirror and an outcome.
- The deployment knobs that would select them are absent, not stubbed:
  no config field accepts a value it would ignore.

## Consequences

- A capture gap is possible and visible, never a slower write. A bridge
  that is full or whose records are refused counts a gap; operators watch
  `tpx_bridge_gap_alert`. A bridge Envoy cannot reach shows in Envoy's
  `tpx_bridge` cluster and access-log stats, which operators alert on too.
- Records in Kafka are as confidential as the broker makes them.
- The P09 gate does not check either feature.

## Alternatives rejected

- **Level 2 now, behind a switch that is off.** It would ship the buffered
  body path and a filter-to-bridge round trip that no test in this phase
  could hold to the latency budget, for a guarantee nobody has asked for
  yet; and an off switch is still code every write passes.
- **Record encryption against a mocked KMS.** The envelope would be
  tested, the part that fails in production (KMS permissions, data-key
  caching, rotation) would not, and the result would read as BYOK coverage
  it does not have.
- **Mirror the grant's key fields now, for later encryption.** The mirror
  carries identity headers only (ADR 0012's second guard); adding key
  material to it before anything uses it widens what a log or a mirror
  could leak.

## Revisit

When a deployment needs either guarantee. Level 2 first needs a measurement
of what the extra round trip and fsync cost a write on production hardware.
