# Observability

## Logs

- Structured (`tracing`), one event per decision worth explaining: resolve
  outcome, refusal reason, rewrite applied, capture published.
- Fields are the request id, tenant id, logical and physical namespace, route
  and outcome. Never a header value from `key_headers`, never a credential,
  never a CMEK key name, never a body.
- On the hot path, log nothing at `info` for a successful cache hit. Logging
  per request at Envoy's request rates is its own latency budget.

## Metrics

- Counters and histograms with bounded label sets: route, outcome, region.
  Never a tenant id or namespace as a label; that is unbounded cardinality.
- Every metric declared is exported and has a test that reads it. A declared
  metric nobody exports is the documentation drift the plan warns about.
- Cache: hits, stale hits, misses, singleflight joins, evictions, negative
  hits. Resolver: latency, outcome by gRPC code. Capture: in Envoy, writes
  admitted, queued, refused (`capture_unavailable`) and lost
  (`capture_lost`); in the bridge, published, dropped, spooled bytes.

## Access log

Envoy's access log carries `x-tpx-tenant`, `x-tpx-logical-ns` and
`x-tpx-physical-ns`, set by the module, and never a secret.
