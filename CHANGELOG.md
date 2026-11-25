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
- Mutation capture to Kafka (`tpx-bridge`): mirrored mutations joined with
  their outcome, a disk spool, claim checks for large bodies, gap metrics.
- Replay of captured mutations into another tenant (`tpx-replay`), resumable
  from its consumer group, with a bounded stop on SIGTERM.
- `tpx-mock-resolver`, the resolver the proxy's own tests use.
- A user guide (`docs/guide/`) whose configurations are tested files under
  `deploy/`.

### Measured

- Added p99 over plain Envoy on a cache hit: between -0.15 and +0.4 ms below
  saturation on a shared four-vCPU host (`docs/product/perf/`).
- 1,000 concurrent requests for a new tenant: one resolver call.
- A soak with a two-minute resolver outage: no errors for cached tenants,
  503 for new tenants only during the outage.
