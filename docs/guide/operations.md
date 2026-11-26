# Operating tp-proxy

## Metrics

The module's metrics are in Envoy's `GET :9901/stats/prometheus`; the
ext_proc service serves the same names on `GET :9902/metrics`.

| Metric | Meaning |
|---|---|
| `tpx_requests_total{route,outcome}` | Requests by route and how the tenant was found (`hit`, `miss`, `stale`, ...) |
| `tpx_local_replies_total{code}` | Requests the proxy answered itself, by reason (`tenant_refused`, `resolver_unavailable`, ...) |
| `tpx_resolver_latency_us` | Time a request waited on the resolver |
| `tpx_resolver_outcomes_total{outcome}` | Resolves a request waited on (its tenant, or the source of a copy or branch), by result: `ok`, a refusal or failure by its gRPC code name (`permission_denied`, `unavailable`, `deadline_exceeded`, ...), `not_connected`, `invalid_grant`, or `cancelled` |
| `tpx_grant_errors_total{reason}` | Grants the proxy could not use: `unroutable` (the grant gives no physical namespace or list prefix for the request) or `no_credential` (a `secret_ref` with no `credential_files` entry, or an empty key) |
| `tpx_capture_total{event}` | Captured writes: `admitted`, `queued` (waiting for the capture budget), `retried`, `capture_unavailable` (refused before turbopuffer saw them) and `capture_lost` (applied, but the record may be missing) |
| `tpx_cache_hits`, `_misses`, `_stale_hits`, `_negative_hits`, `_joins`, `_evictions`, `_refresh_errors` | The resolution cache |
| `tpx_process_resident_bytes`, `tpx_process_peak_resident_bytes` | Memory (ext_proc service) |

Alert on:

- a rising `tpx_cache_stale_hits`: the resolver is down and you are running
  on stale grants, which run out within `2 × cache_ttl_cap_secs` (see below);
- `tpx_local_replies_total{code="resolver_unavailable"}` and any
  `tpx_resolver_outcomes_total` outcome other than `ok` and the refusals
  your resolver gives on purpose;
- any `tpx_grant_errors_total`: the resolver and the proxy's config
  disagree about namespaces or keys;
- `tpx_capture_total{event="capture_unavailable"}` (the bridge is down or
  full, and writes are failing) and `{event="capture_lost"}` (captures
  missing), with the bridge's `tpx_bridge_gap_total` and
  `tpx_bridge_refused_total` ([capture.md](capture.md#health)).

The Envoy admin API, which serves these and can also stop Envoy, listens on
`127.0.0.1:9901` in the shipped configs. Scrape it from the same host or
pod, or move it behind your own access control; never open it to clients.

## Access log

The shipped configs log nothing per request: formatting a line costs every
request. To turn it on, add this under each `http_connection_manager`'s
`typed_config` (beside `stream_idle_timeout`):

```yaml
access_log:
- name: envoy.access_loggers.stdout
  typed_config:
    '@type': type.googleapis.com/envoy.extensions.access_loggers.stream.v3.StdoutAccessLog
    log_format:
      json_format:
        start: '%START_TIME%'
        method: '%REQ(:METHOD)%'
        region: '%REQ(X-TPX-CLUSTER)%'
        tenant: '%REQ(X-TPX-TENANT)%'
        namespace: '%REQ(X-TPX-LOGICAL-NS)%'
        status: '%RESPONSE_CODE%'
        details: '%RESPONSE_CODE_DETAILS%'
        duration_ms: '%DURATION%'
        upstream: '%UPSTREAM_CLUSTER%'
```

and with it this early header mutation, which drops every `x-tpx-*`
header the client sent before any filter runs (on a listener that already
has `early_header_mutation_extensions`, such as a capturing one, add the
`remove_on_match` item to its `mutations` instead):

```yaml
early_header_mutation_extensions:
- name: envoy.http.early_header_mutation.header_mutation
  typed_config:
    '@type': type.googleapis.com/envoy.extensions.http.early_header_mutation.header_mutation.v3.HeaderMutation
    mutations:
    - remove_on_match:
        key_matcher: { prefix: x-tpx- }
```

Without it a client could put any tenant in the line of a request the
proxy refused: the brain removes those headers only on a request it
forwards. Each request is one JSON line. `tenant`, `namespace` and `region` are the
brain's decision, empty on a request it answered itself; `details` is `tpx_local_reply` when the proxy answered
itself, `direct_response` when the grant named a region with no cluster,
and Envoy's own reason otherwise. Add no `%REQ(...)%` of a header the
client sends: `authorization` and your resolver's headers carry the
client's credential. The e2e tier runs this exact block on both backends
and checks no credential appears.

## Health checks

| Piece | Probe | Fails when |
|---|---|---|
| Envoy | `GET :10000/healthz` on the client listener | Envoy is draining, or `POST :9901/healthcheck/fail` was sent. Envoy answers it before the brain, so it never reaches the resolver or turbopuffer |
| ext_proc service | `GET :9902/live`, `GET :9902/ready` | `/ready` fails from SIGTERM on, while open streams finish; `/live` holds while the process serves |
| Bridge | `GET :9092/live`, `GET :9092/ready` | Both fail once a pipeline task (join, builder or sender) has stopped, and the bridge then exits non-zero so its supervisor restarts it. `/ready` also fails while the spool is full and every captured write would be refused |

Point a load balancer at Envoy's `/healthz`, and the orchestrator's
liveness and readiness probes at the sidecars' `/live` and `/ready`.

## When things fail

| Failure | What clients see |
|---|---|
| Resolver down or slow | Known callers keep working from stale grants, for a while; a caller never seen before gets 503 until it is back. Each cached entry is served stale for up to `cache_ttl_cap_secs` past its TTL, so with the defaults and TTLs of at least five minutes every caller is refused about 5 to 10 minutes into an outage |
| Resolver refuses | 403, cached for a few seconds |
| Grant names a region with no cluster | 502 `invalid_grant` from Envoy's catch-all route (`direct_response` in the access log) |
| Grant the proxy cannot use (no namespace mapping, or a key it does not hold) | 502 `invalid_grant`, counted by `tpx_grant_errors_total{reason}` |
| A forbidden route (delete, patch metadata, copy, recall) | 403 |
| turbopuffer error | Passed through unchanged |
| turbopuffer silent | Envoy's 504 after 120 s for the whole response; a stream that carries nothing either way for 60 s is reset |
| Bridge down | Captured writes get 503 `capture_unavailable` after `admit_timeout_ms`, before turbopuffer sees them; other routes are unaffected |
| Kafka down | Nothing while the bridge spools; once the spool is within a margin of `spool_max_bytes` (`max_pending_bytes` plus 1,280 records at the inline cap, at most a quarter of the spool), captured writes get 503 as above until Kafka drains it (`tpx_bridge_refused_total{reason="spool_full"}`, one per retry; `tpx_bridge_dropped_total{reason="spool_full"}` counts records lost when the spool filled anyway) |
| ext_proc service down | 500 |
| Envoy config update (a new listener or filter config) | Nothing directly, but the filter's cache, resolver connection and runtime belong to its config, so the new one starts cold: every caller's next request is a cache miss, and the resolver sees a burst of one resolve per active caller. Size the resolver for it, or roll config changes across nodes |

Every 503 the brain answers itself (`resolver_unavailable`,
`capture_unavailable`) carries `Retry-After: 1`; a 503 from Envoy or from
turbopuffer is theirs, unchanged. The full list of what
clients can get back is in [errors.md](errors.md).

The soak in [docs/product/perf/soak.md](../product/perf/soak.md) runs a
resolver outage in the middle of steady traffic: every known tenant was
served throughout, and new tenants got 503 only during the outage.

## Latency

The module's added p99 over a plain Envoy route measured between -0.15 and
+0.4 ms (the spread is host noise; its own work is about 20 µs a request),
below saturation on a shared four-vCPU host; ext_proc adds more. Both are
measured by `cargo xtask e2e scale` and recorded in
[docs/product/perf](../product/perf/README.md). To keep it low:

- Size Envoy's `--concurrency` to the CPUs you give it. The module does no
  blocking work on Envoy's threads.
- Leave `runtime_threads` at 1 unless resolver traffic is heavy: it only
  carries cache misses.
- Keep the resolver on the same host (it is a Unix socket for a reason) and
  answer in well under `resolver_deadline_ms`.
- Return long enough `ttl_seconds` and `fingerprint_ttl_seconds` that most
  requests hit the cache.

## Sizing

| Piece | What to size | How |
|---|---|---|
| Cache | `cache_capacity` (100,000) | One entry per caller fingerprint, its grant included, and one per recent refusal. Set it above the callers one node sees within `cache_ttl_cap_secs`; past it the least recently used are evicted and come back as misses |
| Envoy, capture on | memory | `workers × (max_unacked_bytes + stream_window_bytes)`, 68 MiB a worker by default ([capture.md](capture.md)) |
| Bridge | memory | About 15 MiB for each large write it claim-checks at once, at most `workers × 16` per Envoy it serves |
| Bridge | `spool_max_bytes` (10 GiB) | Captured bytes per second times the Kafka outage you want to ride out. Past the margin below the limit, captured writes get 503 |
| Bridge | disk throughput | Each captured write is fsynced with its batch before the client's 2xx; about half of capture's 1.4 ms p50 is that fsync, so give the spool a local SSD |
| Resolver | requests per second | Misses only, plus one burst of a resolve per active caller on each Envoy config update |

## Upgrades

- The module is built for one Envoy version (v1.37.0 for this release).
  Upgrade Envoy and the module together. To move to a new Envoy release:
  1. Change `ENVOY_VERSION` in `xtask/src/release.rs`.
  2. Change every file `cargo xtask envoy-pin` names; the check runs in
     `cargo xtask ci` and fails while any is left behind.
  3. Re-read the notes in `crates/tpx-module-sdk/src/stream.rs` against
     the new release's `dynamic_modules` source: the module's `unsafe`
     relies on which callbacks Envoy runs inline.
  4. Run `cargo xtask gate P13` and `cargo xtask gate P18` on both
     backends.
- The resolver proto is frozen at v1: an older resolver keeps working
  against a newer proxy.
- Capture records carry `tpx-version`, and `tpx-replay` (like any
  consumer that decodes with `tpx-core`) refuses a version it does not know
  rather than guessing. So upgrade the
  consumers (`tpx-replay`, anything built on `tpx-apply`) before the bridge,
  and roll back in the other order: the bridge first, then the consumers.
  A change to the record within v1 only adds headers, which older
  consumers ignore; anything else is a new version.
- Drain a proxy node the way you drain any Envoy (`/healthcheck/fail`, then
  stop). The cache is per node and refills from the resolver.

## Checking a deployment against real turbopuffer

The proxy's own tests run against a mock built from turbopuffer's API
documentation. To check the module against the real service, with a key
for a throwaway organisation (the suite writes and then deletes one
namespace):

```bash
TPUF_API_KEY=... TPUF_REGION=aws-us-east-1 cargo xtask smoke --real
```

It runs the guide's config for that region unchanged, with the mock
resolver granting a tenant without CMEK, and checks a write, a query, a
scoped namespace list and a delete. It is not part of any gate.

The suite does not cover CMEK, since it would need a real KMS key. One
behaviour needs that check before CMEK tenants use branches: the proxy
injects the tenant's `encryption` member into a `branch_from_namespace`
write, and turbopuffer's docs say a branch inherits the source's key. If
turbopuffer refuses the member there, the branch fails with its 400 and
nothing is created, so the failure is safe but CMEK tenants cannot branch.
The fix would be to stop injecting on branches. The member is inserted at
the start of the body, before the streaming scanner can know a branch is
coming, so that fix moves the insert to the end of the object.
