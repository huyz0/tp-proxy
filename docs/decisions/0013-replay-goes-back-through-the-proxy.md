# 0013. Replay sends records back through the proxy with the target's identity

Status: Accepted; amended by [0033](0033-apply-writes-records-straight-to-turbopuffer.md) in P15, which offers direct apply beside it as a library
Date: 2026-11-24
Plan decision: D13 in [00-requirements.md](../plan/00-requirements.md)

## Context

Captured records must be replayable into other namespaces or clusters. A replayer that talks to turbopuffer directly would need upstream keys, tenant mapping and CMEK logic, duplicating the proxy.

## Decision

The replayer consumes Kafka, retargets each record by rewriting the logical namespace and identity headers for the target tenant, and sends it through a tp-proxy instance like any client. The proxy applies the target's mapping, credential and CMEK key.

## Consequences

- The replayer holds no turbopuffer keys and no tenant logic.
- Each target gets its own namespace mapping and its own CMEK key automatically.
- Replay throughput is bounded by the proxy and the resolver, and replay traffic is itself captured unless the replayer marks it and the bridge skips it (P10).

## Alternatives rejected

**Replay straight to turbopuffer.** Faster, no proxy load. Rejected because the replayer would need upstream keys and would have to reimplement mapping and CMEK injection.
