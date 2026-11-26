# 0005. The resolver returns the headers its answer depended on, and the proxy caches by their fingerprint

Status: Accepted; the grant per `(tenant, logical namespace)` is amended by [ADR 0034](0034-cached-grants-are-per-caller-and-route-class.md): each fingerprint holds its own grant
Date: 2026-11-24
Plan decision: D5 in [00-requirements.md](../plan/00-requirements.md)

## Context

To cache before calling the resolver, the proxy must know which parts of a request determine the tenant. It cannot parse the tenant itself (R4). HTTP's `Vary` header solves the same problem for response caches: the origin names the request headers its answer depended on.

## Decision

Every `ResolveResponse` carries `key_headers`, the header names the answer depended on. The proxy caches a fingerprint, SHA-256 of those header values plus the namespace, to the tenant, and separately a grant per `(tenant, logical namespace)`. On each request it computes the fingerprint for each known `key_headers` set and looks both up before calling anything.

## Consequences

- Cache hits need no resolver call and no parsing of tenant logic in the proxy.
- A resolver that under-reports `key_headers` makes the proxy reuse an answer for requests that should differ. That is a resolver bug with a security impact, so the field is required and the mock resolver's tests exercise it.
- The fingerprint uses a digest (`sha2`), which is not wire crypto and is allowed by `xtask crypto-free` (ADR 0008).

## Alternatives rejected

**Cache by the whole header set.** No resolver cooperation needed. Rejected because headers such as request ids and timestamps vary per request, so the hit rate would be zero.

**The proxy extracts a tenant key by config (a header name or JWT claim).** Fast and simple. Rejected because R4 says the parsing is sometimes non-trivial and belongs to the operator.
