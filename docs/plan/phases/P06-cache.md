# P06: Fingerprint and grant cache

**Goal.** The cache that makes a hit cost microseconds and keeps the resolver off
the request path, ported from pgprox's grant cache and extended with what it lacks.

**Depends on.** P05. **Unblocks.** P07.

## Design

- Two maps: `fingerprint -> (tenant_id, expires_at)` and
  `(tenant_id, logical_namespace) -> (Arc<Grant>, fresh_until, stale_until)`.
  Sharded (for example 64 shards by hash) behind `parking_lot` or `std` mutexes;
  a hit allocates nothing and returns an `Arc<Grant>`.
- Fingerprint = SHA-256 over the namespace, the route class, and for each name in
  a `key_headers` set (sorted) its value or a distinct absent marker. Hash with
  `aws-lc-rs` is not allowed in `tpx-cache` (crypto-free); use the `sha2` crate,
  which is a hash, not a cipher, and allow it explicitly in `crypto-free`.
- The cache remembers the distinct `key_headers` sets seen (bounded, usually one)
  and tries each.
- Singleflight per resolve key with a cancellation-safe guard and a recheck after
  claiming (both from pgprox `cache.rs`); followers re-read the cache rather than
  trusting the leader's result.
- TTLs: fingerprint `min(fingerprint_ttl, cap)`; grant fresh for
  `min(grant.ttl, cap)`, then stale-while-revalidate for up to one more cap, during
  which a hit triggers one background refresh. (Amended in P06: while the
  resolver is unreachable a fingerprint past its TTL also serves for up to one
  more cap, so an outage is invisible; see the P06 spec.) Negative entries (refusals only)
  for 5 s. Unavailability is never cached; a stale grant is served while the
  resolver is down until `stale_until`.
- Bounded by entry count with eviction (sampled LRU or CLOCK), never refusal.
- `invalidate(tenant, namespace?)` for push invalidation from `WatchInvalidations`.
- Counters: hit, stale_hit, miss, negative_hit, eviction, refresh_error. Exposed
  through a snapshot struct for P07 to export.
- All time through the injected `Clock`.

## Tasks

| ID | Task |
| --- | --- |
| P06.1 | Fingerprint computation and key-header set tracking |
| P06.2 | Sharded maps, TTLs and eviction |
| P06.3 | Singleflight with cancellation safety |
| P06.4 | Stale-while-revalidate and serve-stale-on-outage |
| P06.5 | Negative cache and invalidation |
| P06.6 | Counters and allocation-count test for a hit |
| P06.7 | Benches: hit path instructions |

## Acceptance criteria

- **P06-AC1** Given 1,000 concurrent lookups for one uncached key, when resolved through a counting `FakeResolver`, then exactly one resolve happens and all 1,000 get the grant.
- **P06-AC2** Given a leader whose future is dropped mid-resolve, when followers wait, then one becomes the next leader and none hangs.
- **P06-AC3** Given two requests that differ only in a header named in `key_headers`, when looked up, then they get different fingerprints; differing only in an unnamed header, then the same.
- **P06-AC4** Given a grant past `fresh_until` but before `stale_until`, when looked up, then it is returned immediately and exactly one background refresh starts.
- **P06-AC5** Given the resolver unavailable and a stale grant, when looked up, then the stale grant is served; past `stale_until`, then unavailable.
- **P06-AC6** Given a refusal, when looked up again within 5 s, then refused without a resolve; given unavailability, then a resolve every time.
- **P06-AC7** Given a full cache, when a new entry arrives, then an old one is evicted and the new one is stored.
- **P06-AC8** Given a hit, when measured, then zero heap allocations.

## Gate

`cargo xtask gate P06`: `ci` passes, 95% coverage for `tpx-cache`, allocation test passes, hit-path bench recorded as a budget, criteria traced.
