# 0019. Request outcomes come from Envoy's gRPC access log; module metrics use the SDK

Status: Accepted; its access log half superseded by [0031](0031-captured-writes-wait-for-the-bridge.md) in P13 (outcomes ride the capture stream's trailers, and no gRPC access log is configured); the metrics half stands. P18 ships an optional stdout access log for diagnostics, off by default ([operations.md](../guide/operations.md#access-log))
Date: 2026-11-24
Plan question: Q4 in [P01](../plan/phases/P01-envoy-spike.md). Serves [0011](0011-capture-uses-mirroring-and-an-outcome-join.md).

## Context

The bridge joins each mirrored write with its outcome from the access log
(ADR 0011). That needs the request id, the response status and the
`x-tpx-*` headers. The module also needs counters and histograms. The
question was whether the SDK can emit them, or whether the module must serve
a reserved admin path the way envoy-osproxy does.

## Decision

- An `HttpGrpcAccessLogConfig` on the module's listener sends entries to the
  bridge, with `additional_request_headers_to_log: [x-tpx-tenant,
  x-tpx-logical-ns, x-tpx-physical-ns, x-tpx-cluster]`. The headers the module
  sets are visible because the access log reads the final request header
  map. Credential headers are never listed (ADR 0018).
- Module metrics are defined in the config factory with the SDK
  (`define_counter`, `define_histogram`; the labelled `_vec` forms exist but the probe did not exercise them) and
  incremented from filter callbacks. Envoy exports them under
  `dynamicmodulescustom.<name>` in `/stats`, and unprefixed in
  `/stats/prometheus`. There is no reserved `/_tpx/metrics` path.

Measured result (P01-AC4, `p01_ac4_access_log_fields`, passing): the entry
carried `request_id` (the client's `x-request-id`), `response_code` 200,
`x-tpx-tenant`, `x-tpx-cluster` and `upstream_cluster: tpuf_b`. The SDK
counter `tpx_probe_requests_total` appeared in both stats formats. The
histogram `tpx_probe_resume_overshoot_us` appeared after the stats flush.

## Consequences

- The ALS entry's `request.path` is the *rewritten* path and
  `original_path` is empty, so the bridge relies on `x-tpx-logical-ns` and
  `x-tpx-physical-ns`, not on the path.
- The probe set and logged `x-tpx-tenant` and `x-tpx-cluster` only; the
  `x-tpx-logical-ns` and `x-tpx-physical-ns` headers follow the same path but
  were not measured.
- Histograms reach `/stats` only on the stats flush, so tests that read them
  set `stats_flush_interval`.
- The access log is lossy by design (Envoy's ALS has no acknowledgements).
  ADR 0011's join must handle a missing outcome, which P09 owns.

## Alternatives rejected

**A reserved `/_tpx/metrics` path served by the module.** Not needed, since
SDK metrics reach Envoy's own stats sinks. It would also add a request path
that has to be kept off the data plane.
