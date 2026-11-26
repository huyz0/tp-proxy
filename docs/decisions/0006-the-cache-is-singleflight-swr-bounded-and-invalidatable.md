# 0006. The cache uses singleflight, stale-while-revalidate, bounded TTLs, eviction and optional push invalidation

Status: Accepted; refusals per route and invalidation of every caller's grant are amended by [ADR 0034](0034-cached-grants-are-per-caller-and-route-class.md)
Date: 2026-11-24
Plan decision: D6 in [00-requirements.md](../plan/00-requirements.md)

## Context

pgprox's grant cache is the starting point and lacks stale-while-revalidate, eviction and metrics. A cold-start storm of 1,000 concurrent requests for one tenant must cause exactly one resolver call. A grant must not outlive the credential it carries. Refusals must be cheap to repeat but must not hide a fix for long.

## Decision

The cache in `tpx-cache` provides: singleflight per key; stale-while-revalidate, serving a stale grant while one background refresh runs; a negative cache for refusals only (5 s), never for unavailability; TTL as `min(resolver ttl, credential expiry, cap)`; a size bound with eviction; and optional push invalidation through `WatchInvalidations`.

## Consequences

- Resolver load is bounded by distinct keys, not by request rate.
- A resolver outage is invisible while grants are within their stale window, and a 503 after.
- Revocation takes up to one TTL unless the resolver implements push invalidation. Operators who need instant revocation implement it.

## Alternatives rejected

**Plain TTL cache.** Simple. Rejected because every expiry stalls the next request on a resolve and a cold storm multiplies resolver calls.

**Cache unavailability too.** Shields the resolver during an outage. Rejected because it turns a transient resolver blip into seconds of 503s for tenants who would have succeeded on retry.
