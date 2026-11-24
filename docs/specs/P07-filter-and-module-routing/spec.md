# P07 spec: filter brain and dynamic module, read routes end to end

Source: [docs/plan/phases/P07-filter-and-module-routing.md](../../plan/phases/P07-filter-and-module-routing.md).
Decisions: ADR 0002 (the filter transforms, Envoy forwards), 0003 and 0016
(async resume), 0017 (header-matched region routes), 0018 (credential in
filter state), 0019 (SDK metrics, access log).

## Problem

Every piece exists on its own: the classifier and rewrites (P03), the
resolver client (P05), the cache (P06), and a spike that proved the Envoy SDK
can pause and resume (P01). Nothing yet joins them into a filter that a stock
Envoy loads, so no request has reached a tenant's physical namespace.

## Scope

In:

- `tpx-filter`: the per-request state machine over `EnvoyActions`, with
  `FakeActions` beside the trait. Classify, cache lookup, resolve on miss
  through a spawned future, permission check, rewrite, credential handling
  per ADR 0018, `x-tpx-*` headers, list and metadata response mapping,
  metric events and the `x-tpx-decision` header. The filter config parser.
- `tpx-module-sdk`: the adapter from the Envoy v1.37.0 Rust SDK to
  `EnvoyActions`, the Tokio runtime per filter config, the scheduler resume,
  SDK metrics. `tpx-module`: the cdylib.
- `deploy/envoy/module.yaml`, the module image build, a mock resolver image,
  and the `read` and `perf` Docker tiers.
- The hit-path bench and the first instruction and allocation budgets.

Out:

- **Write and async copy bodies (P08).** Until P08 wires the scanner, the
  filter answers `Write` and `AsyncCopy` with 404 `route_not_supported`:
  forwarding them unscanned would skip CMEK injection and source checks.
- **`WatchInvalidations` (deferred, plan amended).** The P05 client exposes no
  watch call and the mock answers `UNIMPLEMENTED`, so there is nothing to
  consume yet. Grants expire on their TTL. The phase that adds the client's
  watch wires it to `Cache::invalidate`.
- The ext_proc backend (P11), capture and the access-log receiver (P09).

## Acceptance criteria

`xtask trace` runs on every commit, so a criterion is declared (bold id) in
the commit that adds its test; until then it is marked pending.

- **P07-AC1** Given tenant `acme` and logical `orders`, when the client queries `/v2/namespaces/orders/query` through Envoy, then minifugu receives `/v2/namespaces/t_acme__orders/query` and the client gets its rows.
- **P07-AC2** Given the client's `authorization: Bearer client-token`, when the request reaches the mock, then the mock sees the upstream key and never `client-token`.
- **P07-AC3** Given tenants `acme` and `globex`, when `globex` targets `orders`, then it reaches `t_globex__orders`, never `t_acme__orders`; list for `globex` never shows `acme` namespaces.
- **P07-AC4** Given an unknown route, when sent, then 404 `route_not_supported` and nothing reaches upstream.
- **P07-AC5** Given `x-tenant: refuse-x`, then 403 `tenant_refused`; given `boom-x` with no cached grant, then 503 `resolver_unavailable`.
- **P07-AC6** Given a resolver that takes 30 ms, when 100 requests for new tenants run on a one-worker Envoy, then cached-tenant requests interleaved with them add under 2 ms at p50 and p90 over a quiet run of the same loop, and none takes 15 ms, half of one held resolve (the worker is never blocked; ADR 0024).
- **P07-AC7** Given region `b` in the grant, when routed, then the request reaches cluster `b`.
- **P07-AC8** Given a cache hit, when benchmarked, then instructions and allocations are within the recorded budget (ADR 0025).
- **P07-AC9** Given a query response of 10 MiB, when it passes the module, then it is not buffered (Envoy memory stays under 4 MiB above baseline).

## Decisions made while building

- **A `secret_ref` names a key file Envoy mounts.** ADR 0018 carries the
  credential in filter state, and Envoy cannot pick an SDS secret per
  request. So `credential_files` in the filter config maps each
  `secret_ref` to a file mounted into Envoy (a Kubernetes secret volume,
  say); the module reads every file once when the filter config loads, and
  the filter puts the key for the grant's ref in `tpx.credential`. An
  `api_key` grant goes in as it is. A ref the config does not hold, or an
  empty key, answers 502 `invalid_grant`: the request is never forwarded
  without the tenant's key. Rotating a key means reloading the filter
  config. Single-key deployments can still use `credential_injector` with
  SDS on the cluster and leave `credential_files` empty only if every grant
  names an `api_key`; otherwise they map their one ref.
- **Client copies of `x-tpx-*` are removed.** Every request header starting
  `x-tpx-` is the proxy's own; the client's copies are removed before the
  proxy sets its values, so a client cannot pick a cluster or name a tenant
  in the access log.
- **`authorization` is always removed**, then every `credential_headers`
  entry.
- **A local reply is the callback's last call.** Sent from `on_scheduled`
  (a resumed miss), `send_local_reply` may finish the stream and free the
  filter before it returns; the first Docker run segfaulted recording the
  metric after it. `Filter::reply` sets its state and records its metric
  first, and `FakeActions` records any request-side call made after the
  reply, which every test that checks a reply asserts is empty.
- **The test clusters speak HTTP/1.1; the deployed ones TLS and HTTP/2.**
  The mock turbopuffer serves HTTP/1.1 only, so the Docker tiers' generated
  bootstrap uses plain h1 clusters; `deploy/envoy/module.yaml` uses TLS with
  `h2` for real regions. Both come from `tpx_testkit::module_bootstrap`.
- **The mock resolver gains `region-<r>-`.** A tenant prefixed
  `region-b-` gets region `b`, so a test can reach the second cluster
  (the mock) while plain tenants go to `local` (minifugu).
- **Hit-path measurements use `NullActions`.** `tpx_filter::null` drives a
  real `Filter` through actions that only hand out the request headers, so
  the bench and the allocation test count the filter's own work, not the
  fake's bookkeeping (ADR 0025).
- **Trailers are held like bodies.** Envoy releases stopped headers when
  trailers arrive and the filter returns `Continue`, so request trailers
  during a resolve return `StopIteration`; otherwise an h2 client could send
  a request upstream unrewritten and unstripped. Response trailers that end
  a buffered list or metadata body trigger its mapping. Both are tier-1
  tests; the Docker client speaks HTTP/1.1 without trailers.
- **A dropped resolve still wakes its stream.** If the task is dropped
  before answering (runtime shutdown, a panic), the stream is resumed, reads
  no answer and replies 503 instead of waiting for Envoy's idle timeout.
- **Deployed TLS clusters verify turbopuffer's certificate** against the
  image's CA bundle and the SNI name: each tenant's key goes to that peer.
