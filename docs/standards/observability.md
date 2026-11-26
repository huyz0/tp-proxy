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
  hits. Resolver: latency, outcome by gRPC code (`tpx_resolver_outcomes_total`); grants the proxy cannot use, by reason (`tpx_grant_errors_total`). Capture: in Envoy, writes
  admitted, queued, refused (`capture_unavailable`) and lost
  (`capture_lost`); in the bridge, published, dropped, spooled bytes.

## Access log

The shipped configs have none: a line per request is its own latency
cost. The one the guide offers (`ACCESS_LOG` in `tpx-testkit`, held equal to
the block in `docs/guide/operations.md` by a test, and run by the e2e tier on
both backends) logs the brain's decision headers `x-tpx-tenant`,
`x-tpx-logical-ns` and `x-tpx-cluster`, the status and Envoy's response code
details, with an early header mutation that drops any `x-tpx-*` header the
client sent so it cannot forge them. Never a header the client sent: those
carry its credential.
