# P08 spec: writes, CMEK and context injection, copy and branch authorization

Source: [docs/plan/phases/P08-writes-and-cmek.md](../../plan/phases/P08-writes-and-cmek.md).
Decisions: ADR 0008 (injection only), 0009 (sources map through the same
tenant), 0010 and 0017 (streamed scan and splice), 0021 and 0022 (the
scanner's strictness and budgets), 0016 (pause and resume).

## Problem

P07 routes every header-only request but answers `Write` and `AsyncCopy`
with 404, because forwarding a write unscanned would skip CMEK injection and
let a client name another tenant's namespace as a copy source. The P04
scanner exists on its own; nothing feeds it a request body.

## Scope

In:

- `tpx-filter`: the request body path for `Write` and `AsyncCopy`. Each
  received chunk goes through `tpx-json`'s scanner and on to Envoy
  unbuffered; only a chunk the scanner changes is copied. The encryption
  member is inserted per the grant, a client `encryption` is refused, copy
  and branch sources are mapped through the tenant's grants, and
  `source_api_key` is dropped. `content-length` is removed; a compressed
  body is 415. A violation found mid-stream ends the request with a local
  reply.
- The encryption serializer, the one function that knows the shape.
- `tpx-json`: a source the map cannot answer yet suspends the scan instead
  of failing it, so a copy source that misses the cache resolves off the
  worker like a header miss.
- `tpx-module-sdk`: the body callbacks in streaming mode.
- The `write` and `isolation` Docker tiers, the write benches and the CMEK latency budget.

Out:

- Capture (P09) and the ext_proc backend (P11).
- `UpdateSchema` and `PatchMetadata` bodies. The plan's scope line lists
  them, but the route table gives both "body handling: none" and neither
  body can carry `encryption` or a source in turbopuffer's API, so they stay
  header-only. `PatchMetadata` is gated by `allow_patch_metadata` (P07).
  The plan is amended here rather than routed around.
- `WatchInvalidations`, still deferred (P07).

## Acceptance criteria

`xtask trace` runs on every commit, so a criterion is declared (bold id) in
the commit that adds its test; until then it is marked pending.

- **P08-AC1** Given a grant with key K and context C, when the client writes rows, then the mock receives a body whose `encryption` is `{"mode":"customer-managed","key_name":K,"<context_field>":C}` and the rows unchanged.
- **P08-AC2** Given a grant with key K and no context, when written, then `encryption` has no context field; minifugu metadata shows `cmek.key_name = K`.
- **P08-AC3** Given a grant with no `kms`, when written, then the upstream body is byte-identical to the client's.
- **P08-AC4** Given a client body containing `encryption`, for every grant case, then 400 `encryption_is_managed` and the namespace is unchanged.
- **P08-AC5** Given `copy_from_namespace: "orders"` from tenant `acme`, then the upstream body names `t_acme__orders`; given a source that resolves to another tenant or an unmapped name, then 403 `source_not_permitted`; `source_api_key` never reaches upstream.
- **P08-AC6** Given a 256 MiB write, when streamed through, then it succeeds and Envoy memory stays under 32 MiB above baseline.
- **P08-AC7** Given `content-encoding: gzip` on a write, then 415.
- **P08-AC8** Given a grant without `allow_delete_namespace`, when the client deletes the namespace, then 403 and nothing reaches upstream.
- **P08-AC9** Given a 1 MiB write, when measured on the three-leg harness, then CMEK injection adds under 0.5 ms p50.

## Decisions made while building

- **A source needs the destination's permission only.** A copy or branch
  is gated by the destination grant's `allow_copy_and_branch`; the source
  grant must be the same tenant's, and its own permissions are not
  consulted. Within one tenant, a namespace it may copy is one it owns
  (ADR 0009 keys sources by the request's own headers). A grant that
  should forbid reading a namespace by copy needs a per-source permission,
  which the resolver contract does not carry yet.
- **The write route also covers the async copy spellings.** An async copy
  can arrive as `POST /v2/namespaces/{ns}` with `Prefer: respond-async`,
  which classifies as `Write`, so the write rules also map a top-level
  `source_namespace` and refuse `dest_encryption` and a top-level
  `source_api_key`.

- **AC9 is measured net of the mock.** The mock's own cost for a body that
  carries `encryption` is about 0.2 ms on a 1 MiB write, which a plain
  "with key minus without" comparison charges to the module. The `write`
  tier runs four legs each round, in alternating order: the module with a
  key, Envoy alone sending the keyed body the module forwards, the module
  without a key, and Envoy alone sending the plain body. The gate judges
  the median of `(cmek - envoy_cmek) - (plain - envoy_plain)` per round
  (`Check::CmekWrite`, `target/perf/cmek-write.json`). Three runs on the
  development container measured -119, 90 and about 0 us against the
  500 us budget; the instruction bench puts the key's cost at about 4,300
  instructions on a 1 KiB write (`filter_write_1kib_cmek` minus
  `filter_write_1kib`).

- **The encryption member is built per write.** `encryption::member(kms,
  context_field)` serializes `"encryption":{"mode":"customer-managed",
  "key_name":K,"<context_field>":{...}}` with `serde_json` string escaping
  and the context in key order (a `BTreeMap`), so the same grant always
  gives the same bytes and captures are reproducible. An empty context
  omits the field. The member is built once per write request, one small
  allocation beside a body that is usually far larger; caching it would
  need a field on `tpx-cache`'s entry for no measurable gain.
- **`context_field` is checked at load.** It must be a JSON-safe name other
  than `mode` and `key_name`, which it would otherwise overwrite.
- **A source maps through the same request's grants.** For
  `copy_from_namespace` and `branch_from_namespace` in a write, and the
  source of an async copy, the filter looks the source up in the cache with
  the request's own headers, exactly as if the client had addressed that
  namespace. A grant for another tenant, a refusal (the resolver's answer
  for a name the tenant does not have), or a name that is not a valid
  namespace is 403 `source_not_permitted`. An unavailable resolver with
  nothing cached is 503 `resolver_unavailable`. A source in the body
  needs `allow_copy_and_branch`; without it the write is 403
  `operation_not_permitted`.
- **An async copy has its own body.** The OpenAPI spec gives `POST
  /v2/namespaces/{ns}/async` a `CopyFromNamespaceRequest`: a top-level
  `source_namespace`, `source_api_key`, `source_region` and
  `dest_encryption`, not a write's `copy_from_namespace`. So it gets its
  own rules (`Rules::turbopuffer_async_copy`): the member goes in as
  `dest_encryption`, a client `dest_encryption` or `encryption` is 400
  `encryption_is_managed`, `source_namespace` (and, in case, the write
  keys) are mapped, and a top-level `source_api_key` is 403
  `source_not_permitted`. The scanner can strip `source_api_key` inside a
  source object, where it holds the whole value, but not a top-level member
  whose key it has already forwarded; refusing is the safe reading of
  "always stripped", and the proxy reads every source with the tenant's
  own key anyway.
- **A stale source serves, and is not refreshed.** The write that names it
  does not spend a refresh ticket on a namespace it only reads from; the
  next request that addresses the namespace refreshes it.
- **The mock resolver answers by namespace too.** For sources a tenant does
  not have, `unmapped-*` is `NOT_FOUND`, `down-*` is unavailable and
  `foreign-*` is a grant for tenant `foreign`; `noperm-*` tenants get no
  permissions. `FakeResolver` and the mock binary share the table
  (`tpx_testkit::resolver`).
- **A source that misses the cache suspends the scan.** The scanner's
  `SourceMap` gains `pending()`: when the map returns `None` and says it is
  pending, the scanner stops at the end of that value, holding it, and
  `feed` reports how much of the chunk it consumed. The filter rebuilds the
  chunk as the output so far followed by the unscanned rest, returns
  `Watermark` so Envoy holds it and what follows under flow control,
  resolves the source off the worker, and finishes the scan in
  `on_scheduled`. A cached source costs nothing extra.
- **A violation mid-stream is a local reply.** The bytes before it may
  already be upstream. `send_local_reply` ends the stream, which resets the
  upstream request; if the response has already started, Envoy resets the
  stream instead, and the client sees the upstream's answer or a reset.
  The reply is the callback's last call (the P07 use-after-free rule), and
  it is counted as a local reply (`Metric::BodyRefused`), not as a second
  request.
- **A write with no body is 400 `invalid_body`** at the header phase:
  every write route needs a JSON object.
- **`content-length` is always removed on a scanned route**, even when
  nothing will be inserted, since a source rewrite also changes the
  length. Envoy re-frames the body: HTTP/2 needs nothing, and the HTTP/1.1
  test clusters get chunked encoding.
- **Any `content-encoding` but `identity` is 415**
  `compressed_body_not_supported`, before the cache lookup. Every value of
  the header counts, so a second `content-encoding` cannot slip past.
- **The mock records bodies by length past 8 MiB.** `/_mock/requests`
  gains `body_len` and, for UTF-8 bodies up to 64 KiB, `body_text`, the
  exact bytes as forwarded (byte-identical checks need it); `body` is
  `null` past 8 MiB so a 256 MiB write does not make the recording 256 MiB.
- **AC6 sends 4 KiB short of 256 MiB.** The mock reads up to turbopuffer's
  256 MiB limit, and the injected member makes the forwarded body longer
  than the client's. The first run measured about 1 to 1.5 MiB of growth in
  Envoy's `allocated` over 100 samples.
- **Trailers end the body.** A trailer phase on a scanned route finishes
  the scan, so a body cut short before its trailers is `invalid_body`.

## Open questions

- **Key case.** Isolation assumes turbopuffer matches top-level keys
  exactly (P04). The `write` tier sends `Encryption` to minifugu, which
  refuses it (400) as an unknown field; real turbopuffer's answer is not
  known.
- **Prove mode.** The plan's gate asks that the encryption-refusal and
  isolation checks be shown to fail when disabled. They are written as
  checks returning a result, and `prove_the_encryption_and_isolation_checks_fail_without_the_module`
  runs both through the router-only listener to the mock, where no module
  enforces them, and requires both to fail, then pass through the module
  on the same stack. P12 generalizes this into `xtask e2e --prove`.
- **Async copy's path** (P03). The documented form, `POST
  /v2/namespaces/{ns}` with `Prefer: respond-async`, classifies as `Write`
  and is scanned the same way, so both forms are covered.
