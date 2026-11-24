# 0002. The filter transforms the request and Envoy forwards it

Status: Accepted
Date: 2026-11-24
Plan decision: D2 in [00-requirements.md](../plan/00-requirements.md)

## Context

A filter can either rewrite the request in place and let Envoy's router send it, or dispatch its own upstream request. Envoy already owns connection pooling, HTTP/2, retries, TLS to turbopuffer, outlier detection and per-region load balancing. envoy-osproxy ADR-002 made the same choice for the same reason.

## Decision

The module never sends the main request itself. It rewrites `:path`, headers and the body stream, sets `x-tpx-cluster` to choose the region cluster, clears the route cache, and continues. Envoy's router does the forwarding. The only calls the module makes on its own are to the resolver (ADR 0004).

## Consequences

- Pooling, retries, TLS and load balancing are Envoy configuration, tested by Envoy.
- Region selection is a header plus cluster config, so adding a region is a config change.
- The module cannot fan one client request out to several upstream requests. Nothing in turbopuffer's API needs that (ADR 0007).

## Alternatives rejected

**Dispatch from the module.** Full control over the upstream call, including fan-out. Rejected because it duplicates Envoy's pooling and TLS inside the module, links an HTTP client and TLS stack into Envoy (against ADR 0008's crypto boundary), and loses Envoy's observability of the upstream leg.
