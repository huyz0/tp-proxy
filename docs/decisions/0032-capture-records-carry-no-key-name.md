# 0032. Capture records carry no key name

Status: Accepted
Date: 2026-11-26
Plan task: P13.11 in [P13](../plan/phases/P13-capture-backpressure.md). Amends [ADR 0031](0031-captured-writes-wait-for-the-bridge.md) (what the capture stream is sent) and the record value of [ADR 0011](0011-capture-uses-mirroring-and-an-outcome-join.md); P09-AC1's "including the injected `encryption`" no longer holds.

## Context

The capture stream was sent the body exactly as forwarded upstream, so a
record held the member the filter inserts: the tenant's KMS key name and
encryption context. `docs/product/mission.md` says a key name never
reaches a Kafka record or the capture stream. The two disagreed from P09
on, and PR #24 left the question open.

Huy decided on 2026-11-26 that records do not need the key, since it is
resolved again at replay. Replay already removed the member before
sending (`tpx_replay::body::STRIPPED`) and let the proxy inject the
target tenant's key, so nothing read it.

## Decision

The filter strips the member it inserted from what it sends the bridge.
Records hold the client's body with the namespace and source rewrites
applied, and no `encryption` or `dest_encryption` member. The mission
stands as written.

- **Where.** In the filter, on the capture leg (`tpx_filter::Strip`), so
  the key name never leaves Envoy towards the bridge. Stripping in the
  bridge would have kept the name on the stream and in the spool.
- **How.** The scanner inserts the member, and a comma when other members
  follow, before the first token after the opening brace. The filter knows
  the member's length, so `Strip` drops it by position as the chunks go
  by: no second parse, no allocation, and any chunk split. A body with no
  key inserted is sent untouched.
- **Accounting.** The bytes counted as sent, the window and the bridge's
  read reports all count the stripped body. Admission still charges the
  client's `content-length`. The stripped body can exceed it only by the
  growth of rewritten copy and branch sources, which admission did not
  charge before either; removing the member makes that undercount
  smaller.

## Alternatives rejected

- **Strip in the bridge.** Simpler to write, but the key name would still
  cross the capture stream and sit in the spool, which the mission also
  forbids.
- **Parse the body again on the capture leg.** Finding the member with a
  second scanner costs a full scan per captured write on the hot path,
  where its position and length are already known.
- **Keep the member and change the mission.** Nothing reads it: replay
  strips it and injects the target's key. Keeping it only spreads a key
  name to every consumer of the topic.

## Consequences

- A record no longer says which key a write was applied with. Replay
  writes with the key the target tenant has at replay time. After a key
  rotation, a replayed write uses the new key, which is what replay to a
  live tenant should do.
- A claim-checked object holds the stripped body too: object storage
  never holds a key name.
- Record encryption in the bridge, which ADR 0028 keeps open "per tenant
  from the grant's `kms` fields", can no longer take the key from the
  stream. If it is built, the bridge has to resolve the tenant's key
  itself.
- A consumer that read `encryption` from a record has to resolve the
  tenant instead. Within this repo only replay consumed records, and it
  already ignored the member.
