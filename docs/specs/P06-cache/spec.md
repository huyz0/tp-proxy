# P06 spec: fingerprint and grant cache

Source: [docs/plan/phases/P06-cache.md](../../plan/phases/P06-cache.md).
Decisions: ADR 0005 (fingerprints), ADR 0006 (singleflight, SWR, bounds).

## Problem

A cache hit must cost microseconds and touch no I/O, so the filter (P07) can
finish it on the Envoy worker. A miss must call the resolver once per key,
however many requests wait on it, and a resolver outage must be invisible
while a grant is within its stale window.

## Scope

In:

- `tpx-cache`: fingerprints over the headers the resolver named, the
  `key_headers` sets seen, sharded bounded maps with TTLs and eviction,
  singleflight, stale-while-revalidate, the negative cache, invalidation,
  counters, an allocation test for a hit, and a hit-path instruction bench.
- The P06 gate row.

Out:

- Spawning refreshes and resolves on a runtime, and exporting the counters
  (P07). The cache hands back a refresh ticket and a future; P07 runs them.
- Consuming `WatchInvalidations` (P07 wires the stream to `invalidate`).

## Acceptance criteria

`xtask trace` runs on every commit, so each criterion is declared (bold id) in
the commit that adds its test; until then it is marked pending.

- **P06-AC1** Given 1,000 concurrent lookups for one uncached key, when resolved through a counting `FakeResolver`, then exactly one resolve happens and all 1,000 get the grant.
- **P06-AC2** Given a leader whose future is dropped mid-resolve, when followers wait, then one becomes the next leader and none hangs.
- **P06-AC3** Given two requests that differ only in a header named in `key_headers`, when looked up, then they get different fingerprints; differing only in an unnamed header, then the same.
- **P06-AC4** Given a grant past `fresh_until` but before `stale_until`, when looked up, then it is returned immediately and exactly one background refresh starts.
- **P06-AC5** Given the resolver unavailable and a stale grant, when looked up, then the stale grant is served; past `stale_until`, then unavailable.
- **P06-AC6** Given a refusal, when looked up again within 5 s, then refused without a resolve; given unavailability, then a resolve every time.
- **P06-AC7** Given a full cache, when a new entry arrives, then an old one is evicted and the new one is stored.
- **P06-AC8** Given a hit, when measured, then zero heap allocations.

## Decisions made while building

- **The route class is the namespace slot.** (Superseded by ADR 0033 in
  P14: grants are per fingerprint and route class.) The plan hashes "the namespace,
  the route class, and the key headers". A grant is per `(tenant, logical
  namespace)` whatever the route, so the only class that changes the answer
  is namespace versus `List`: the digest holds `1, len, name` for a namespace
  route and `0` for `List`. Route-level restrictions belong in
  `Permissions`, which every grant carries.
- **The encoding is unambiguous and short.** A one-byte version, then every
  name and value prefixed by its length as a LEB128 varint, so a typical
  request (namespace and one key header) fits one SHA-256 block; each value is tagged and the list is terminated, so an
  absent header, one empty value, two values and their concatenation all
  differ.
- **Refusals carry no `key_headers`, so they are keyed by the union, and
  cached only when the request carries every union name.** The proto gives a
  refusal no header list (ADR 0020 is frozen), so the negative cache keys on
  the namespace plus the values of every name in every set seen so far. That
  is safe only if the refused request is described by those names. With two
  schemes (one tenant keyed on `x-api-key`, another on `authorization` whose
  set the cache has not seen yet), a bad `authorization` request with no
  `x-api-key` would otherwise be stored under "`x-api-key` absent" and refuse
  every good `authorization` client of the namespace. So a refusal is cached
  only when some set is known and every union name has a value in the
  request; otherwise the next request asks again.
- **Followers trust only a transport failure, and only on a keyed flight.**
  Followers re-read the cache after the leader finishes. If the leader's
  resolve failed as `DeadlineExceeded` or `NotConnected`, which say nothing
  about the request, followers return that error rather than each waiting
  out a deadline in turn, but only when the flight key held request headers.
  On a cold cache the key is the namespace alone, shared by every tenant,
  so one tenant's slow lookup must not fail another's.
- **A fingerprint past its TTL serves only during an outage (plan
  amended).** A fingerprint stands for a client credential, and
  `fingerprint_ttl` is bounded by that credential's expiry (proto comment,
  ADR 0006). So with the resolver answering, a fingerprint past
  `min(fingerprint_ttl, cap)` is a miss, and stale-while-revalidate applies
  to grants whose fingerprint is still good. Once a resolve or refresh finds
  the resolver unreachable, the cache marks it down until the next answer,
  and while down a fingerprint serves for one more cap: that is ADR 0006's
  outage trade, an outage is invisible within the stale window. A miss whose
  resolve finds the resolver down re-reads the cache and serves that stale
  entry rather than failing. Resolvers get the most from SWR by giving a
  grant a shorter TTL than the fingerprint.
- **The refresh ticket belongs to the fingerprint.** A refresh resolves one
  request's headers, so it revalidates that mapping and its grant together.
  A refused refresh removes the request's fingerprint, not the grant: one
  client's expired token must not evict its tenant for every other client.
  An unreachable resolver marks the cache down and counts a refresh error;
  a broken answer counts one; either leaves the stale entry until its end.
  A ticket that is dropped unspent, or outlived by a newer entry, gives the
  right back without touching the newer one.
- **A zero TTL is not cached.** A grant or fingerprint TTL of zero is used
  once and not stored.
- **At most `MAX_KEY_SETS` (8) sets are remembered.** Each costs one digest
  per lookup. A set past the bound is not remembered and its answers are not
  cached under it.
- **Eviction is exact LRU within a shard.** An insert into a full shard drops
  dead slots first, then the least recently used. The scan is
  `capacity / 64` slots and runs only on a miss's insert.
- **A refusal holds for the request, on every route of its namespace.**
  (Superseded by ADR 0033 in P14: a refusal holds for its route.)
  Keyed by namespace and the union's values, a refusal answers 403 for 5 s
  to the same headers on that namespace, whatever the route, matching the
  grant model. A refused refresh also records one, on the same condition.
- **An invalidation beats a resolve already in flight.** Every
  invalidation bumps an epoch; a resolve or refresh captures it before
  asking and does not store its answer if it moved, so a push cannot be
  undone by an answer from before it.
- **Fingerprint map hashes are keyed.** The digest is unkeyed, so its bytes
  are mixed with the cache's random key before choosing a shard and bucket;
  otherwise a client could grind header values into one shard.
- **Invalidation drops grants, not fingerprints.** (Since ADR 0033 the
  grant lives in the fingerprint's entry, and both go.) `invalidate(tenant,
  Some(ns))` drops one grant and `invalidate(tenant, None)` every grant
  the tenant holds, `List` included. Fingerprints that pointed there miss
  on their next lookup and resolve again.
- **The allocation test counts with `stats_alloc`.** The workspace forbids
  `unsafe`, so the test cannot write its own `GlobalAlloc`; `stats_alloc`
  (MIT, dev-only) is the counting allocator, in its own test binary with one
  test and a positive control. It covers a fresh hit and a stale one.
- **Counters are relaxed atomics, counted by `lookup` only.** Re-reads inside
  a resolve do not count as lookups; a follower counts as a join.
- **The hit bench is recorded, not yet budgeted.** `cache_hit` (one key
  set, four request headers) costs 4,824 instructions and `cache_miss`
  8,614 (it digests twice: the set, then the union for the negative cache),
  under valgrind, where `sha2` runs its portable code: real hardware with
  SHA extensions spends less. ADR 0015 sets instruction budgets from P07's
  first measurement of the whole hit path (target under 20,000), so P06
  records these in `crates/tpx-bench/baselines/instructions.json` and the
  gate checks they are recorded. Moving from a 19-byte tag and `u32`
  lengths to a version byte and varints took the hit from 8,026 to 4,662 (keying the map hash after review added
  about 160),
  since the digest dropped from two blocks to one.
