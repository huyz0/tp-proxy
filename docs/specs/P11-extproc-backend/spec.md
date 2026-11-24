# P11 spec: the ext_proc backend

Source: [docs/plan/phases/P11-extproc-backend.md](../../plan/phases/P11-extproc-backend.md).
Decisions: ADR 0001 (ext_proc is the second transport), 0016 (pause and
resume), 0017 (routing by header and route cache clear), 0018 (the
credential rides in filter state), 0026 (what ext_proc does differently).

## Problem

The brain (`tpx-filter`) runs only inside Envoy, as a dynamic module. An
operator who wants crash isolation, or to deploy the proxy logic on its own
schedule, has no option: a panic in the module is a crashed Envoy worker,
and a new module is a new Envoy image. The ext_proc backend puts the same
brain in its own process behind Envoy's External Processing filter, and
must pass the same e2e suites.

## Scope

In:

- `tpx-extproc`: a library and a binary. `ExtProcActions` implements
  `EnvoyActions` over ext_proc messages; `Stream` drives one `Filter` per
  gRPC stream; `Service` is the tonic `ExternalProcessor`; the binary
  serves it on a Unix socket and its metrics on a side port.
- The processing modes: request headers always; the request body
  `STREAMED` and request trailers only on scanned routes; response headers
  for list, metadata and (when on) the decision header; the response body
  `BUFFERED` for list and metadata only. Each is asked for per request
  with `mode_override`, and the filter config allows only those overrides.
- Per-request cluster selection: the brain's `x-tpx-cluster` header and
  `clear_route_cache: true`, on the same header-matched routes the module
  uses, so a cleared cache can only land on a region's cluster or the
  catch-all 502.
- The credential through Envoy's `set_filter_state` filter into the same
  `tpx.credential` filter state the module sets (ADR 0026).
- `deploy/envoy/extproc.yaml`, generated, with the service on a Unix socket.
- The `read`, `write`, `isolation` and `perf` Docker tiers parameterized by
  backend (`cargo xtask e2e <tier> --backend extproc`), the crash tier for
  AC2, and the three-leg latency for ext_proc.

Out:

- Capture (P09) and replay (P10): the ext_proc bootstrap gets the access
  log and mirror when P09's land, from the same generator.
- `FULL_DUPLEX_STREAMED` body mode and observability mode.
- Any change to the brain's decisions. The one `tpx-filter` addition is a
  read-only accessor, `Filter::routed_on`.

## Acceptance criteria

- **P11-AC1** Given the e2e suites from P07 and P08, when run with `--backend extproc`, then every test passes.
- **P11-AC2** Given an ext_proc service crash, when a request arrives, then Envoy answers per its configured failure mode (`failure_mode_allow: false` gives 500) and the next request after restart succeeds.
- **P11-AC3** Given region `b`, when routed through ext_proc, then the request reaches cluster `b`.
- **P11-AC4** Given a 256 MiB write, when streamed through ext_proc, then memory in the ext_proc process stays under 32 MiB above baseline.

## Decisions made while building

- **A miss awaits inside the stream's task.** The module pauses the worker
  and resumes through the SDK scheduler (ADR 0016). Here the brain is
  unchanged: its `Resume` handle is a `tokio::sync::Notify`, and the
  stream's task selects on Envoy's next message and the wake. Envoy sends
  no body before the headers are answered, so a header miss holds nothing
  else.
- **A held body is answered when the brain continues.** A copy source that
  misses suspends the scan and the brain returns `Watermark`. In STREAMED
  mode Envoy keeps sending chunks and waits for an answer to each, in
  order, so the adapter keeps the held chunks as Envoy's buffered part and
  answers them all when the brain calls `continue_decoding`: unchanged
  chunks with no mutation, and a changed hold as one replacement in the
  first chunk's answer with the rest cleared.
- **Only the last change to a header goes out, and no-ops do not.** Envoy
  applies a mutation's removals before its sets, so the adapter keeps one
  change per name. A set to the value the header already has is dropped,
  so `:path` goes out only when it changes, and every value is sent as
  `raw_value` with `OVERWRITE_IF_EXISTS_OR_ADD` (envoy-osproxy's lessons).
- **A 502 built in the response body phase is an immediate response.**
  The module rewrites `:status` on the upstream's response (ADR 0023).
  ext_proc's header mutation cannot change `:status`, so the adapter turns
  the brain's replacement into an `ImmediateResponse` with the same status,
  body and headers, the decision header included.
- **The response body is whole.** BUFFERED mode sends the whole body in one
  message even when trailers follow, so the adapter hands it to the brain
  as the end of the stream and asks for no response trailers.
- **Metrics keep the module's names.** The service counts
  `tpx_requests_total`, `tpx_local_replies_total`,
  `tpx_resolver_latency_us` and the cache gauges under the same names and
  labels as the module, and serves them as Prometheus text on
  `GET /metrics` (default port 9902), so one dashboard reads either
  backend. The cache gauges are read when scraped, not once a second.
- **One config for both backends.** The binary reads the module's filter
  config JSON from `--config`; `runtime_threads` sizes the service's
  runtime, which here runs every stream rather than only resolves.

## Measured: the backend comparison

The `perf` tier's three-leg method on each backend, 2,000 interleaved cache
hits per leg on this sandbox (one Docker host, 2026-11-24). The two runs are
separate stacks, so compare each brain with its own Envoy-alone leg:

| Backend | Envoy alone p50 / p99 | With the brain p50 / p99 | Added p50 / p99 |
| --- | --- | --- | --- |
| module | 703 / 1,762 us | 739 / 2,011 us | 36 / 249 us |
| ext_proc | 818 / 2,166 us | 1,321 / 3,507 us | 503 / 1,341 us |

ext_proc costs about half a millisecond more per request than the module:
a gRPC stream over a Unix socket per request, and one round trip per
message Envoy sends. That is the price of crash isolation and an
independent deploy; the module stays the default and the one with a
latency budget (`ThreeLeg`). The gate records the comparison
(`Check::BackendComparison`) rather than budgeting ext_proc. P12 can
profile the service's share (the musl allocator, the single runtime thread,
tonic's per-stream setup) before deciding whether ext_proc gets a budget.
