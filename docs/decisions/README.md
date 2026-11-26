# Decisions

One record per decision that is expensive to reverse. Numbers are never reused; a
superseded record stays, with `Status: Superseded by [NNNN](...)`. `cargo xtask adrs`
checks numbering and sections. Write one with the `adr` skill.

| ADR | Decision |
| --- | --- |
| [0001](0001-rust-dynamic-module-is-the-primary-backend.md) | A Rust dynamic module is the primary backend; ext_proc is a second transport |
| [0002](0002-the-filter-transforms-and-envoy-forwards.md) | The filter transforms the request and Envoy forwards it |
| [0003](0003-a-cache-miss-pauses-and-resumes-asynchronously.md) | A cache hit stays on the worker; a miss pauses the stream and resumes asynchronously |
| [0004](0004-tenant-resolution-is-a-grpc-sidecar-behind-a-trait.md) | Tenant resolution is a gRPC service over a Unix socket, behind a trait |
| [0005](0005-the-resolver-returns-key-headers-for-fingerprint-caching.md) | The resolver returns the headers its answer depended on, and the proxy caches by their fingerprint |
| [0006](0006-the-cache-is-singleflight-swr-bounded-and-invalidatable.md) | The cache uses singleflight, stale-while-revalidate, bounded TTLs, eviction and optional push invalidation |
| [0007](0007-one-tenant-per-request.md) | Each request belongs to one tenant and each namespace to one tenant |
| [0008](0008-byok-is-injection-only.md) | BYOK is injection only: the proxy injects the key and context and does no crypto |
| [0009](0009-copy-and-branch-sources-map-through-the-same-tenant.md) | Copy, branch and async-copy sources map through the same tenant's grant |
| [0010](0010-write-bodies-are-streamed-through-a-scanner.md) | Write bodies are streamed through an incremental scanner; queries are headers-only |
| [0011](0011-capture-uses-mirroring-and-an-outcome-join.md) | Capture uses Envoy request mirroring and the access log, joined in a bridge |
| [0012](0012-the-upstream-credential-never-reaches-the-mirror-or-kafka.md) | The upstream credential never reaches the mirror leg or Kafka |
| [0013](0013-replay-goes-back-through-the-proxy.md) | Replay sends records back through the proxy with the target's identity |
| [0014](0014-test-against-minifugu-and-our-own-mock.md) | Test against minifugu and our own mock; real turbopuffer only later |
| [0015](0015-thresholds-are-constants.md) | Coverage, performance and secret-leak thresholds are constants; changing one needs an ADR |
| [0016](0016-async-resume-uses-the-sdk-scheduler.md) | A cache miss resumes through the SDK scheduler from the module's runtime |
| [0017](0017-routing-and-streamed-body-rewrite-in-the-module.md) | Region routing by header and route-cache clear; write bodies rewritten chunk by chunk |
| [0018](0018-upstream-credential-is-an-upstream-filter-fed-by-filter-state.md) | The upstream credential is added by an upstream filter on the turbopuffer clusters, fed from filter state |
| [0019](0019-access-log-and-sdk-metrics.md) | Request outcomes come from Envoy's gRPC access log; module metrics use the SDK |
| [0020](0020-the-resolver-proto-is-frozen-at-v1.md) | The resolver proto is frozen at v1, compiled in Rust, with its status mapping |
| [0021](0021-the-write-scanner-checks-structure-not-every-scalar.md) | The write scanner checks the top level strictly and only the structure inside values |
| [0022](0022-write-scan-instruction-budgets.md) | Write-scan instruction budgets are set from P04's first measurement |
| [0023](0023-an-unmappable-list-or-metadata-response-is-502.md) | A list or metadata response the proxy cannot map is replaced by 502 `upstream_response_invalid` |
| [0024](0024-ac6-judges-hit-latency-against-a-quiet-control.md) | P07-AC6 judges hit latency during a resolve storm against a quiet run of the same loop |
| [0025](0025-query-hit-instruction-and-allocation-budgets.md) | The filter's query-hit budgets are set from P07's first measurement |
| [0026](0026-extproc-hands-the-credential-over-as-a-header-into-filter-state.md) | The ext_proc backend hands the credential over as a header, which Envoy turns into the same filter state |
| [0027](0027-the-capture-record-and-producer-seam-live-in-tpx-core.md) | The capture record and the producer seam live in `tpx-core` |
| [0028](0028-durability-level-2-and-record-encryption-wait.md) | Durability level 2 and record encryption wait for a real need |
| [0029](0029-the-sweep-is-judged-below-saturation-and-the-soak-by-its-record.md) | The concurrency sweep is judged below saturation, request-interleaved, best of three; the soak by its record |
| [0030](0030-pass-through-paths-are-operator-rules-under-the-tenant-grant.md) | Pass-through paths are operator rules, served under the tenant's grant, never on a namespace path |
| [0031](0031-captured-writes-wait-for-the-bridge.md) | Captured writes wait for the bridge: the filter streams them to it and holds the answer for its acknowledgement |
| [0032](0032-capture-records-carry-no-key-name.md) | Capture records carry no key name: the filter strips the member it inserted from what the bridge is sent |
| [0033](0033-apply-writes-records-straight-to-turbopuffer.md) | Apply writes captured records straight to turbopuffer, resolving each one again |
| [0034](0034-cached-grants-are-per-caller-and-route-class.md) | Cached grants are per caller and route class: each fingerprint holds its own grant, and a read's answer never serves a mutation |
| [0035](0035-capture-records-leave-in-completion-order.md) | Capture records leave in completion order: a write never waits for another in its namespace; sequential writes stay ordered |
| [0036](0036-capture-records-are-zstd-compressed.md) | Capture records are zstd-compressed (level 1) by default; the operator's `kafka` settings can choose another codec |
| [0037](0037-extproc-captures-on-its-own-bridge-connection.md) | The ext_proc backend captures on its own HTTP/2 connection to the bridge, tells Envoy to wait for each hold, and keeps one budget for the process |
