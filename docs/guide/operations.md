# Operating tp-proxy

## Metrics

The module's metrics are in Envoy's `GET :9901/stats/prometheus`; the
ext_proc service serves the same names on `GET :9902/metrics`.

| Metric | Meaning |
|---|---|
| `tpx_requests_total{route,outcome}` | Requests by route and how the tenant was found (`hit`, `miss`, `stale`, ...) |
| `tpx_local_replies_total{code}` | Requests the proxy answered itself, by reason (`tenant_refused`, `resolver_unavailable`, ...) |
| `tpx_resolver_latency_us` | Time a request waited on the resolver |
| `tpx_cache_hits`, `_misses`, `_stale_hits`, `_negative_hits`, `_joins`, `_evictions`, `_refresh_errors` | The resolution cache |
| `tpx_process_resident_bytes`, `tpx_process_peak_resident_bytes` | Memory (ext_proc service) |

Alert on a rising `tpx_cache_stale_hits` (the resolver is down and you are
running on stale grants), on `tpx_local_replies_total{code="resolver_unavailable"}`,
and on the bridge's `tpx_bridge_gap_total` ([capture.md](capture.md)).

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
| Resolver down or slow | Known tenants keep working from stale grants; a tenant never seen before gets 503 until it is back |
| Resolver refuses | 403, cached for a few seconds |
| Grant names a region with no cluster | 502 |
| A forbidden route (delete, patch metadata, copy, recall) | 403 |
| turbopuffer error | Passed through unchanged |
| Bridge down | Captured writes get 503 `capture_unavailable` after `admit_timeout_ms`, before turbopuffer sees them; other routes are unaffected |
| Kafka down | Nothing while the bridge spools; once the spool is within a margin of `spool_max_bytes` (`max_pending_bytes` plus 1,280 records at the inline cap, at most a quarter of the spool), captured writes get 503 as above until Kafka drains it (`tpx_bridge_refused_total{reason="spool_full"}`, one per retry; `tpx_bridge_dropped_total{reason="spool_full"}` counts records lost when the spool filled anyway) |
| ext_proc service down | 500 |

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
- Capture records carry `tpx-version`; a replayer refuses a version it does
  not know rather than guessing.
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
