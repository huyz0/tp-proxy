# P10: Replayer

**Goal.** Rebuild or replicate a namespace into another namespace, tenant or
cluster from the captured stream, with the proxy applying the target's mapping,
key and context.

**Depends on.** P09. **Unblocks.** P12.

## Scope

- `tpx-replay` binary: a Kafka consumer group per replay job, one checkpoint
  (committed offsets) per target.
- Job config: source selector (tenant and logical namespaces, or physical
  namespaces), target mapping (target identity headers to present to the proxy,
  target logical namespace), start position (earliest, timestamp, or offset
  recorded at snapshot time), stop position (now, or follow).
- Per record: resolve claim-checks and verify SHA-256; remove the top-level
  `encryption` key (the proxy re-injects the target's); send the same method and
  route **through the proxy** with the target identity headers; never send
  `copy_from_namespace` or `branch_from_namespace` records unless the job opts in,
  because they depend on source state.
- Backfill recipe documented and tested: record the topic offset, copy the source
  namespace with `copy_from_namespace` through the proxy under the target identity,
  then replay from the recorded offset. Upserts and deletes by id are idempotent,
  so overlap is harmless. Amended in P10: the copy works within one tenant
  only, because the proxy refuses a copy source that belongs to another
  tenant (P08); building a namespace for another tenant is a replay from
  the start of the topic. See the spec and `docs/product/replay.md`.
- Reporting: per-record outcome; conditional writes and filter-based patches or
  deletes that evaluate differently on the target are reported, not hidden.
  A run summary (records applied, skipped, failed, lag).
- Rate limit and concurrency of one in-flight write per namespace to keep order.

## Tasks

| ID | Task |
| --- | --- |
| P10.1 | Job config and record decoding, with golden records from P09 |
| P10.2 | `encryption` stripping using `tpx-json` and claim-check resolution |
| P10.3 | Sender through the proxy, ordering per namespace, retry on 429 with backoff |
| P10.4 | Checkpointing and resume |
| P10.5 | Reporting and run summary |
| P10.6 | e2e: capture into namespace A, replay into namespace B under another tenant with a different key |

## Acceptance criteria

- **P10-AC1** Given 500 captured writes to `acme/orders`, when replayed to `globex/orders_copy`, then querying both through the proxy returns the same rows.
- **P10-AC2** Given source key K1 and target grant key K2 with context C2, when replayed, then the target namespace's metadata shows K2 and C2, never K1.
- **P10-AC3** Given a replay stopped after 200 records, when restarted, then it resumes at record 201 and applies nothing twice.
- **P10-AC4** Given a claim-check record whose object fails its SHA-256, when replayed, then the record is reported failed and the job stops unless configured to skip.
- **P10-AC5** Given a 429 from upstream, when replayed, then the record is retried with backoff and order within the namespace is kept.
- **P10-AC6** Given the replayer's configuration and logs, when searched, then they contain no turbopuffer API key (it only presents target identity headers to the proxy).

## Gate

`cargo xtask gate P10`: `ci` passes, 85% coverage for `tpx-replay`, `xtask e2e replay` passes, criteria traced.
