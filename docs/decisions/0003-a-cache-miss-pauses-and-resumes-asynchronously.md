# 0003. A cache hit stays on the worker; a miss pauses the stream and resumes asynchronously

Status: Accepted
Date: 2026-11-24
Plan decision: D3 in [00-requirements.md](../plan/00-requirements.md)

## Context

Tenant resolution is a network call to a sidecar (ADR 0004). Envoy runs a small number of worker threads, each serving thousands of streams. envoy-osproxy blocks the worker in every filter phase, which is safe only because its lookups are in memory. Blocking a worker for a 5 to 50 ms resolve stalls every other stream on it.

## Decision

A cache hit, fresh or stale, completes on the worker with no I/O. A miss returns `StopIteration`, sends the resolve on the module's own runtime, and resumes the stream through the SDK's scheduler when the answer arrives. Concurrent misses for the same key join one resolve (singleflight, ADR 0006). The module never `block_on`s network I/O on a worker. P01 proves the SDK supports this before anything depends on it.

## Consequences

- Cache misses cost the resolver's latency on the one stream that missed, and nothing on any other stream.
- The module owns a small async runtime and a cross-thread handoff back to the worker, which is the most delicate code in the module.
- If P01 finds the SDK cannot resume a paused stream from another thread, this decision and ADR 0001 are revisited before P07.

## Alternatives rejected

**Block the worker on a miss.** Simple and what envoy-osproxy does. Rejected because one slow resolve stalls thousands of unrelated streams.

**Resolve in ext_authz first, then the module.** Uses Envoy's own async machinery. Rejected because it adds a gRPC hop to every request, including cache hits, unless ext_authz also caches, which duplicates the cache in a second place.
