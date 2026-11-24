# 0007. Each request belongs to one tenant and each namespace to one tenant

Status: Accepted
Date: 2026-11-24
Plan decision: D7 in [00-requirements.md](../plan/00-requirements.md)

## Context

Every turbopuffer route names exactly one namespace in its path, and write batches are per namespace. A mixed-tenant write would need the proxy to split one request into several, each with its own key and credential. Huy confirmed on 2026-11-24 that no bulk splitting is needed.

## Decision

A request resolves to exactly one tenant. Each physical namespace belongs to exactly one tenant. The proxy never splits a request.

## Consequences

- The filter is a single-stream transform, which is what ADR 0002 needs.
- Per-tenant CMEK keys work, because a namespace's key is fixed by its first upsert.
- A client that wants to write for several tenants sends several requests.

## Alternatives rejected

**Split mixed-tenant writes.** Convenient for clients that batch across tenants. Rejected because it requires the module to fan out (against ADR 0002), and partial failure across tenants has no clean answer.

**A shared namespace with a tenant attribute.** Fewer namespaces. Rejected because a namespace has one CMEK key, which rules out per-tenant keys.
