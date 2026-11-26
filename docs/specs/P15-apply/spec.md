# P15 spec: apply captured writes to turbopuffer

Source: [docs/plan/phases/P15-apply.md](../../plan/phases/P15-apply.md).
Decisions: ADR 0033 (apply goes straight to turbopuffer and resolves each
record again), 0032 (records carry no key name), 0009 (sources map
through the same tenant), 0013 (replay through the proxy, which stays).

## Problem

Every successful mutation is on `tpx.mutations`, but the only consumer,
the replayer, sends records back through a proxy. A replica cluster, a
write-behind queue or a rebuild where no Envoy runs needs to apply a
record to turbopuffer itself, with the namespace, API key and CMEK key
the resolver gives for it now.

## Scope

In:

- `tpx-apply`, a library, layer 3 (it uses `tpx-core`, `tpx-route`,
  `tpx-json` and `tpx-filter`'s encryption member).
- `Applier::apply(record, target)`: one record to a verdict.
  1. The body: the value, or the claim-checked object verified against its
     SHA-256.
  2. The client's body again: `encryption` and `dest_encryption` removed
     (records before ADR 0032 carry them), copy sources mapped to logical
     names when copies are enabled; a record that depends on a source is
     skipped otherwise.
  3. The resolve: `ResolveRequest { headers, logical_namespace: target,
     route, request_id }`, headers from the caller's `Identity` plus
     `:method`, `:path` (the logical path), `x-request-id` and
     `x-tpx-apply: 1`.
  4. The checks: the grant permits the route; a write naming a source
     needs `allow_copy_and_branch`; the grant's tenant is the record's,
     unless the caller turns that off for a cross-tenant apply.
  5. Each source: resolved with the same identity; its tenant must be the
     target's.
  6. The body to send: the proxy's scanner with the write or async-copy
     rules, the sources mapped to their physical names, and the grant's
     member from `tpx_filter::encryption::member_named` (`encryption`, or
     `dest_encryption` for an async copy) inserted. No `kms`, nothing
     inserted; an empty context, no context field.
  7. The request: the route's method, its path with the grant's physical
     namespace, `Authorization: Bearer <key>` from an inline `api_key` or
     the file `credential_files` names for its `secret_ref`, the record's
     `content-type`, sent to the endpoint configured for the grant's
     region.
  8. Retry: a resolver that is unavailable, 429, 502, 503, 504 and a
     failed connection are retried with doubling backoff, honouring
     `retry-after` (in seconds) up to five minutes; anything else is the
     answer. A claim check that cannot be read is not retried: the record
     fails, and under `OnFailure::Stop` stays open for a restart.
- `drive(applier, records, options, sink)`: records from any stream, each
  with its partition and offset. Repeats by request id inside a window
  are skipped; one write in flight per target namespace, up to
  `max_in_flight` namespaces; per partition, a checkpoint up to the first
  record not finished, handed to the sink when it moves. A failure under
  `OnFailure::Stop` stays open and ends the run.
- `HttpTransport`: HTTPS (rustls with the platform verifier, so the OS trust store) or plain HTTP, one client
  for every endpoint.

Out:

- A binary and a Kafka consumer. The replayer's consumer and config stay
  in `tpx-replay`; giving it a direct mode on this crate is a follow-up.
- A grant cache. A caller wraps its `Resolver`.
- Dead letters: a dead letter or a non-2xx record is refused as not
  appliable, as in the replayer.

## Acceptance criteria

Each is written in bold, and so traced, by the task that adds its test.

- **P15-AC1** Given a captured write for tenant `acme`, logical `orders`, when applied, then turbopuffer receives it at `t_acme__orders` with `Authorization: Bearer` the key in the file the grant's `secret_ref` names, and with the `encryption` member holding acme's key name and context.
- **P15-AC2** Given grants without `kms`, or with an empty context, when applied, then no encryption member, or a member without the context field, is sent.
- **P15-AC3** Given a record that still carries an `encryption` member naming key K1, when applied under a grant with key K2, then turbopuffer receives K2 and never K1.
- **P15-AC4** Given a resolver that refuses, a grant that does not permit the route, or a grant for another tenant, when applied, then nothing is sent and the verdict names why; given a resolver that is unavailable, then the resolve is retried with backoff and the record fails only after the last attempt.
- **P15-AC5** Given a write that copies from another namespace, when copies are off, then it is skipped; when on, then its source is resolved with the same identity and sent as the source's physical name, and a source of another tenant is refused.
- **P15-AC6** Given records with a repeated request id, two namespaces and a 429 on the first write of one, when driven, then each id is applied once, a namespace's writes are applied in order, and the checkpoint never passes an unfinished record.
- **P15-AC7** Given a claim-checked record, when applied, then the object is sent if its SHA-256 matches and refused if not.
- **P15-AC8** Given the debug output of an applier, a request and every verdict, then no API key, key name or context value appears in it.
- **P15-AC9** Given the mock turbopuffer on a loopback port, when a record is applied through `HttpTransport`, then the mock holds its rows.

## Decisions made while building

- **A namespace delete answered 404 is applied.** At least once means a
  repeat after a crash finds the namespace gone; reporting that as a
  failure would stop a job on its own retry. Other 404s are rejections.
- **Records that cannot be applied fail, they are not skipped.** A dead
  letter, a non-2xx record or a route that is not captured is
  `not_appliable`, as the replayer's `not_replayable`, so a job reading
  the wrong topic stops instead of passing over records.
- **Sources resolve with the record's route.** As the filter does
  (`tpx_filter::sources`), so a grant that depends on the route answers a
  source the way it would for the client's request.
- **The resolver is retried with the same backoff as turbopuffer**, up to
  `retry.max_attempts` resolves, each source too. A refusal or an
  unusable grant is final.
- **The driver takes a stream, not a consumer.** `drive` reads any
  `Stream<Item = Entry>` and hands checkpoints to a `Sink`, so it carries
  no Kafka client; `tpx-replay`'s runner keeps its own signal handling,
  stop positions and rate limit. A stop under `OnFailure::Stop` finishes
  what is in flight and leaves the queue for a restart.
- **`x-tpx-apply` is a hint, not a credential** (review). The filter
  sends a client's headers to the resolver as they are, so a client can
  set it; the docs say to authenticate apply traffic with a token in the
  `Identity`. Stripping `x-tpx-*` from the filter's resolve headers would
  make it trustworthy, and is a filter change for its own task.
- **Identity headers cannot shadow the applier's** (review): one named
  `:method`, `:path`, `x-request-id` or `x-tpx-apply` is dropped.
- **Upstream error text is scrubbed** (review): the grant's key name and
  context values are replaced in `Rejected.error`.
- **Key files are capped at 4 KiB and read on each use**, synchronously;
  a caller applying at a high rate can wrap `Credentials` in a cache.
- **Dedupe is by request id alone**, as in the replayer: one record fanned
  out to two targets in one run reaches only the first, so a run drives
  one target per record.
- **No Docker tier.** The isolation properties of `security.md` are tested
  for the proxy end to end; the apply path's tenant and source checks are
  tested in tier 1 against the fake resolver and the mock's router, and
  over a loopback socket for the transport. An e2e tier against the
  compose stack's resolver and minifugu is a follow-up.
- **The conditional test uses `delete_by_filter`.** The mock answers
  `upsert_condition` with `mock_unsupported`; which members count as
  conditional is the replayer's list (`body::CONDITIONAL_KEYS`).
