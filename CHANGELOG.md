# Changelog

Every release's section is its GitHub release notes: the release workflow
attaches the section whose heading names the tag.

## [0.1.0] - unreleased

The first release: a multi-tenant proxy for turbopuffer running in a stock
Envoy v1.37.0.

### Added

- Tenant resolution through a pluggable gRPC resolver on a Unix socket
  (`tpx.resolver.v1`, frozen), with a fingerprint and grant cache that
  coalesces concurrent misses, serves stale grants while the resolver is
  down, and caches refusals briefly.
- Namespace rewriting for every turbopuffer route, tenant-scoped namespace
  listing, and credential replacement from mounted key files or the
  resolver's grant.
- CMEK key and encryption context injection into writes, copies and
  branches, with per-tenant permissions for delete, metadata, copy and
  recall.
- The brain as an Envoy dynamic module (`libtpx_module.so`, x86_64 and
  aarch64) or as an ext_proc service (`tpx-extproc`).
- Mutation capture to Kafka (`tpx-bridge`): each captured write streams to
  the bridge beside the request and its 2xx waits until the record is
  spooled, so a slow bridge slows writes rather than losing captures; a disk
  spool, claim checks for large bodies, zstd records, gap metrics. Both
  backends capture.
- Replay of captured mutations into another tenant (`tpx-replay`), resumable
  from its consumer group, with a bounded stop on SIGTERM; `tpx-apply`, a
  library that applies records straight to turbopuffer.
- Health checks: Envoy's `/healthz`, and `/live` and `/ready` on the bridge
  and the ext_proc service.
- Diagnostics: resolver outcomes by gRPC code, grant errors by reason, and
  an optional JSON access log (off by default).
- The proxy's own 503s carry `Retry-After: 1`; turbopuffer routes time out after
  120 s (504); the shipped configs keep Envoy's admin API on localhost.
- `tpx-mock-resolver`, the resolver the proxy's own tests use.
- A user guide (`docs/guide/`) whose configurations are tested files under
  `deploy/`.

### Measured

- Added p99 over plain Envoy on a cache hit: between -0.15 and +0.4 ms below
  saturation on a shared four-vCPU host (`docs/product/perf/`).
- 1,000 concurrent requests for a new tenant: one resolver call.
- A soak with a two-minute resolver outage: no errors for cached tenants,
  503 for new tenants only during the outage (capture off, before P13).
- Capture's cost on a write: about 1.4 ms p50, half of it the spool's fsync
  (ADR 0031).
