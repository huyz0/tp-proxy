# P10 spec: replayer

Source: [docs/plan/phases/P10-replay.md](../../plan/phases/P10-replay.md).
Decisions: ADR 0013 (replay goes back through the proxy), 0027 (the capture
record lives in `tpx-core`), 0028 (durability level 2 and record encryption
wait, so a v1 record value is a plain body).

## Problem

P09 puts every successful mutation on `tpx.mutations`, but nothing reads
it. Rebuilding a namespace, copying a tenant's namespace into another
tenant, or replicating into another cluster needs a consumer that re-sends
each record as a client would, so that the proxy applies the target's
mapping, credential, key and context. Without one the topic is write-only.

## Scope

In:

- `tpx-replay`, a library and a binary.
  - A job config (JSON): the source selector, the target's identity headers
    and logical namespaces, start and stop positions, the copy opt-in, the
    failure policy, rate, concurrency and retry settings.
  - Per record: decode with `CaptureRecord::decode`; select; drop repeats
    by `request-id`; resolve a claim check and verify its SHA-256; remove
    the top-level `encryption` and `dest_encryption` members with
    `tpx-json`'s scanner; skip records that depend on source state
    (`copy_from_namespace`, `branch_from_namespace`, `source_namespace`, the
    `async_copy` route) unless the job opts in and maps their sources;
    send the same route and method to the proxy with the target headers.
  - One write in flight per namespace, many namespaces at once, an
    optional rate limit, retry with exponential backoff on 429, 502, 503,
    504 and connection failures, honouring `retry-after`.
  - A checkpoint per job: the committed offsets of the job's consumer group
    (`tpx-replay.<job>`), committed only up to the first record not yet
    finished in each partition.
  - A report: one JSON line per selected record, and a run summary
    (applied, skipped, failed, ignored, conditional, lag).
  - `tpx-replay offsets`: prints the topic's end offsets in the form a job's
    `start` accepts, for the backfill recipe.
- The replay image (`cargo xtask images replay`), the `replay` Docker tier,
  and the backfill recipe in `docs/product/replay.md`, tested there.

Out:

- Consuming the dead-letter topic. A dead letter is a write whose outcome
  is unknown; replaying it is a human decision.
- Encrypted record values (ADR 0028). A v2 record is refused as
  undecodable, so it stops the job rather than being misread.
- TLS to the proxy. The replayer is a sidecar speaking plain HTTP/1.1 to
  an Envoy listener next to it, like the tests' clients.
- Several replayer processes sharing a job. One process per job: the
  partitions are assigned, not balanced.
- Exactly-once across a crash (see "Decisions").

## Acceptance criteria

- **P10-AC1** Given 500 captured writes to `acme/orders`, when replayed to `globex/orders_copy`, then querying both through the proxy returns the same rows.
- **P10-AC2** Given source key K1 and target grant key K2 with context C2, when replayed, then the target namespace's metadata shows K2 and C2, never K1.
- **P10-AC3** Given a replay stopped after 200 records, when restarted, then it resumes at record 201 and applies nothing twice.
- **P10-AC4** Given a claim-check record whose object fails its SHA-256, when replayed, then the record is reported failed and the job stops unless configured to skip.
- **P10-AC5** Given a 429 from upstream, when replayed, then the record is retried with backoff and order within the namespace is kept.
- **P10-AC6** Given the replayer's configuration and logs, when searched, then they contain no turbopuffer API key (it only presents target identity headers to the proxy).

## Decisions made while building

- **The backfill copy works within one tenant only.** The plan's recipe
  copies the source with `copy_from_namespace` through the proxy under the
  target identity. The proxy maps a copy source through the requesting
  tenant and refuses one that resolves to another tenant (P08,
  `source_not_permitted`), so under `globex`'s identity the source `orders`
  is `globex`'s own. The recipe therefore rebuilds a namespace for the same
  tenant (into a new namespace or another region's cluster); copying into
  another tenant is a replay from the start of the topic, and needs the
  topic's retention to cover the namespace's whole history. The plan is
  amended to say so.
- **Replay traffic is captured.** A replayed write is a real mutation of
  the target namespace, so it is captured like any other and the target can
  itself be replayed. ADR 0013 left open a marker the bridge would skip;
  no marker is added, because the filter strips every client `x-tpx-*`
  header and any header a replayer could send, a client could send too, and
  turn capture off for its own writes. A job whose selector matches its own
  target would loop under `follow`; that is the operator's to avoid, and
  the docs say so.
- **The start position applies once.** A job with committed offsets resumes
  from them and ignores `start`; `start` (earliest, a timestamp, or offsets)
  is only where a new job begins. That is what makes a restart resume.
- **The checkpoint is the consumer group's committed offsets.** Records of
  different namespaces share partitions and finish out of order, so each
  partition commits the offset of its first unfinished record. A record
  that fails under `on_failure: stop` stays unfinished: the job stops, and
  a restart begins at it.
- **Nothing twice across a clean stop, at-least-once otherwise.** A stop
  reads nothing more, lets what is in flight finish, commits, then exits.
  Records of several namespaces share a partition, so on a signal the
  runner also applies the queued records below the highest offset any lane
  has started, and the commit passes everything that was applied: after
  the end of `stop: now` or a signal, a restart applies nothing twice
  (AC3). After a failure under `on_failure: stop`, the failed record stays
  unfinished, so a restart re-sends it and any later record of the same
  partition another lane had already applied. A failed final commit exits
  1, since the next run would repeat the work. A
  crash between a write and its commit re-sends that write on restart;
  upserts, patches and deletes by id converge, and records repeated by the
  bridge are dropped by `request-id` within a window of recent ids.
- **The replayer holds no turbopuffer key.** It sends the target's identity
  headers, read from files so a client token is not in the config itself,
  and never logs a header value. The record holds no key either (P09-AC3).
- **Bodies are reshaped by member, not re-serialised.** The scanner reports
  each top-level member's value span; the replayer copies the body without
  the `encryption` and `dest_encryption` members (every occurrence, by
  unescaped name), and copies every other member's text as captured, so
  numbers and vectors replay exactly. Only the separators around a removed
  member are rewritten, and an opted-in copy's renamed source value is
  written by `serde_json`.
- **Copied records map their source explicitly.** A captured copy names its
  source by physical namespace (the proxy mapped it). With `copies.enabled`,
  the job's `copies.sources` maps each physical source to a logical name
  under the target identity, which the proxy maps again; a source not in
  the map fails the record.
- **What a conditional write did on the target is reported.** A record with
  `upsert_condition`, `patch_condition`, `delete_condition`,
  `patch_by_filter` or `delete_by_filter` is marked `conditional` in the
  report with the target's `rows_*` counts, because it can evaluate
  differently on the target than it did on the source.
- **AC5 is a tier 1 test.** The mock's `fault-429-*` faults match the whole
  physical namespace, which through the proxy always starts `t_<tenant>__`,
  so no replayed write can reach one (the same reason as P09-AC2). The
  sender is driven against a local HTTP server that answers 429 first.

## Open questions

None block P10. Replaying dead letters, and replaying across tenants
without full retention, are left to the operator and documented.
