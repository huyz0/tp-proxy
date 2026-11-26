# 0034. Cached grants are per caller and route class

Status: Accepted
Date: 2026-11-26
Plan task: P14.2 in [P14](../plan/phases/P14-review-isolation-and-durability.md). Amends [ADR 0005](0005-the-resolver-returns-key-headers-for-fingerprint-caching.md) (a grant per `(tenant, logical namespace)`) and [ADR 0006](0006-the-cache-is-singleflight-swr-bounded-and-invalidatable.md) (refusals and invalidation); supersedes the P06 spec's "the route class is the namespace slot" and "a refusal holds on every route of its namespace".

## Context

ADR 0005 cached a fingerprint to the tenant and, separately, one grant
per `(tenant, logical namespace)`. Each new resolver answer for that pair
replaced the grant every fingerprint of the tenant pointed at. The
review of 2026-11-26 showed what that does to a resolver that answers
two callers of one tenant differently: with a reader key and an admin
key, the sequence reader, admin, reader sent the reader upstream with
the admin's turbopuffer key, and the reader's DELETE was allowed. Per-key
permissions, per-team turbopuffer keys and per-user KMS context are all
ordinary resolver designs, and the guide never said they were unsafe.

The fingerprint also left the route out, on the reasoning that route
restrictions belong in `Permissions`. But `Permissions` covers only the
risky routes; writes and schema updates are always permitted. A
resolver's only way to make a read-only caller is to refuse by route,
and a read's cached answer then served the caller's writes. Refusals had
the mirror problem: one refused route made every route of the namespace
403 for five seconds.

## Decision

- **A grant belongs to the request it answered.** The cache stores the
  grant in the fingerprint's entry. Two callers are two fingerprints,
  so two grants, and neither can be served the other's. The separate
  grant map is gone.
- **The fingerprint carries a route class.** `Read` (query, explain,
  schema and metadata reads, cache warming, operation polls, `List`),
  `Mutate` (writes, copies, deletes, schema updates, metadata patches,
  recall) and `PassThrough`. Recall changes no data, but it is one of the
  risky routes a resolver may decide on its own, so it is never answered
  from a read's grant. An answer is reused within its class and
  never across. Within a class the grant's `Permissions` still decide
  route by route. A copy or branch source is cached under its write's
  class, the route it is resolved with.
- **A refusal is remembered for its route alone.**
- **Invalidation drops every caller's grant** for the tenant and
  namespace, by walking the fingerprint shards. An answer stored while
  an invalidation runs is removed again if the epoch moved, so the race
  the P06 spec closed before the insert is closed after it too.
- **The fingerprint encoding is version 2**, so no old digest matches.

## Alternatives rejected

- **Keep the shared grant and require it to depend only on the tenant and
  namespace.** A documented rule would have closed the hole only for
  resolvers that read the guide, and it forbids ordinary designs.
- **Key grants by `(tenant, namespace, fingerprint)` in their own map.**
  The same behaviour with a second lock on every hit.
- **Hash the exact route instead of a class.** Every read route of a
  caller would then miss once; the class keeps reads sharing an answer
  while a mutation is always asked about.
- **Add a read-only permission to the proto.** A contract change for one
  case, and it would still leave resolvers that refuse by route served
  the wrong answer.

## Consequences

- A resolver may now decide on any header it lists in `key_headers`, and
  on the route class, and every request gets the answer meant for it.
  The guide says so.
- A cache hit takes one shard lock instead of two and hashes one more
  byte in the same SHA-256 block, so the hit path is no slower.
- Misses rise: one per caller, class and namespace per TTL, where before
  one answer could serve every caller and route of a tenant. The cold
  storm is unchanged (one resolve per class), since singleflight keys
  also carry the class.
- Memory: a tenant with many callers holds one grant each, about 300
  bytes, inside the same `capacity` bound as before.
- `invalidate` is O(entries) instead of O(1) for one namespace. It is a
  rare, background call.
