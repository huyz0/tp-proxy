# P06 contracts

What P07 codes against. Everything is in `tpx-cache`.

## Fingerprints

```rust
pub trait HeaderSource { fn each_value(&self, name: &str, f: &mut dyn FnMut(&[u8])); }
impl HeaderSource for [Header];
impl HeaderSource for Vec<Header>;

pub fn fingerprint<H: HeaderSource + ?Sized>(
    namespace: Option<LogicalNamespaceRef<'_>>, names: &[Box<str>], headers: &H,
) -> Fingerprint;

pub const MAX_KEY_SETS: usize = 8;
```

The filter implements `HeaderSource` over Envoy's header map, giving every
value of a name in request order. Names are lowercased.

## The cache

```rust
pub struct CacheConfig { pub capacity: usize, pub ttl_cap: Duration } // 100,000 per map, 5 min

#[derive(Clone)] // clones share one cache
pub struct Cache;
impl Cache {
    pub fn new(config: CacheConfig, clock: Arc<dyn Clock>) -> Self;
    pub fn lookup<H: HeaderSource + ?Sized>(&self, route: Route, ns: Option<LogicalNamespaceRef<'_>>, headers: &H) -> Lookup;
    pub fn insert(&self, route: Route, headers: &[Header], ns: Option<LogicalNamespace>, resolved: Resolved) -> Arc<CachedGrant>;
}

pub struct CachedGrant; // tenant(), logical_namespace(), grant()

pub enum Lookup {
    Fresh(Arc<CachedGrant>),                                       // continue on the worker
    Stale { grant: Arc<CachedGrant>, refresh: Option<Refresh> },   // continue; spawn the refresh if Some
    Refused(Refusal),                                              // 403 without asking
    Miss,                                                          // resolve
}

pub const NEGATIVE_TTL: Duration; // 5 s
impl Cache {
    pub fn invalidate(&self, tenant: &TenantId, ns: Option<&LogicalNamespace>) -> usize; // None: the whole tenant
}

pub struct Refresh; // Send + 'static; dropping it unspent gives the right back
impl Cache {
    pub async fn refresh<R: Resolver>(&self, resolver: &R, req: ResolveRequest, ticket: Refresh);
}
```

`lookup` allocates nothing and never awaits. `insert` stores the grant in
the fingerprint entry for the answer's `key_headers`, the request's values,
the namespace and the route's class (amended by
[ADR 0033](../../decisions/0033-cached-grants-are-per-caller-and-route-class.md):
it was stored once per `(tenant, namespace)` and shared by every caller); it is what a resolve does with an answer, public
so benches and tests can fill a cache directly.

## Resolving a miss

```rust
impl Cache {
    pub async fn resolve<R: Resolver>(&self, resolver: &R, req: ResolveRequest)
        -> Result<Arc<CachedGrant>, ResolveError>; // Send; singleflight per key
}
```

The key is the namespace plus the values of the union of every set seen.
One caller leads; the rest wait on a `tokio::sync::watch` and then re-read
the cache. A follower returns the leader's error only for
`Unavailable::DeadlineExceeded` or `Unavailable::NotConnected`. Dropping the
leader's future wakes every follower, and one claims the key again.

## Counters

```rust
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct CacheStats { pub hits: u64, pub stale_hits: u64, pub misses: u64, pub negative_hits: u64,
                        pub joins: u64, pub evictions: u64, pub refresh_errors: u64 }
impl Cache { pub fn stats(&self) -> CacheStats; }
```
