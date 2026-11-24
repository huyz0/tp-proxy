//! The cache: fingerprint to tenant, and `(tenant, namespace)` to grant.
//!
//! A lookup digests the request once per known `key_headers` set, finds the
//! grant key the fingerprint maps to, and returns the grant behind an `Arc`.
//! Nothing on that path allocates or awaits.

use std::hash::{BuildHasher, Hash, Hasher, RandomState};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard};
use std::time::Duration;

use tpx_core::{
    Clock, Fingerprint, Grant, Header, LogicalNamespace, LogicalNamespaceRef, Refusal, Resolved,
    TenantId, Timestamp,
};

use crate::fingerprint::{HeaderSource, KeySets, Remembered, fingerprint};
use crate::refresh::Refresh;
use crate::shard::{Prehashed, Sharded};
use crate::stats::{CacheStats, Counters, bump};

/// How long a refusal is remembered (ADR 0006): long enough to absorb a
/// retry storm, short enough that a fix on the resolver shows quickly.
pub const NEGATIVE_TTL: Duration = Duration::from_secs(5);

/// Sizes and caps. The defaults suit one Envoy with many tenants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheConfig {
    /// Entries per map (fingerprints, grants, refusals), split over 64
    /// shards.
    pub capacity: usize,
    /// The most any TTL may be: a grant is fresh for `min(ttl, cap)` and a
    /// fingerprint for `min(fingerprint_ttl, cap)`; each is then stale for up
    /// to one more `cap`.
    pub ttl_cap: Duration,
}

impl Default for CacheConfig {
    fn default() -> Self {
        Self {
            capacity: 100_000,
            ttl_cap: Duration::from_mins(5),
        }
    }
}

/// A grant as the cache holds it, with the tenant and namespace it is for.
#[derive(Debug)]
pub struct CachedGrant {
    tenant: TenantId,
    logical_namespace: Option<LogicalNamespace>,
    grant: Grant,
}

impl CachedGrant {
    /// The tenant.
    #[must_use]
    pub fn tenant(&self) -> &TenantId {
        &self.tenant
    }

    /// The logical namespace; `None` for a `List` grant.
    #[must_use]
    pub fn logical_namespace(&self) -> Option<&LogicalNamespace> {
        self.logical_namespace.as_ref()
    }

    /// The grant.
    #[must_use]
    pub fn grant(&self) -> &Grant {
        &self.grant
    }
}

/// `(tenant, logical namespace)`, hashed once when made.
#[derive(Debug)]
pub(crate) struct GrantKey {
    pub(crate) tenant: TenantId,
    pub(crate) namespace: Option<LogicalNamespace>,
    pub(crate) hash: u64,
}

impl GrantKey {
    pub(crate) fn new(
        hasher: &RandomState,
        tenant: TenantId,
        namespace: Option<LogicalNamespace>,
    ) -> Self {
        let hash = hasher.hash_one((
            tenant.as_str(),
            namespace.as_ref().map(LogicalNamespace::as_str),
        ));
        Self {
            tenant,
            namespace,
            hash,
        }
    }

    fn is_for(&self, namespace: Option<LogicalNamespaceRef<'_>>) -> bool {
        self.namespace.as_ref().map(LogicalNamespace::borrowed) == namespace
    }
}

impl PartialEq for GrantKey {
    fn eq(&self, other: &Self) -> bool {
        self.hash == other.hash && self.tenant == other.tenant && self.namespace == other.namespace
    }
}

impl Eq for GrantKey {}

impl Hash for GrantKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write_u64(self.hash);
    }
}

impl Prehashed for Arc<GrantKey> {
    fn prehash(&self) -> u64 {
        self.hash
    }
}

/// A fingerprint as a map key: its first eight bytes are its hash.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FpKey(pub(crate) Fingerprint);

impl FpKey {
    fn hash64(self) -> u64 {
        let b = self.0.as_bytes();
        u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
    }
}

impl Hash for FpKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write_u64(self.hash64());
    }
}

impl Prehashed for FpKey {
    fn prehash(&self) -> u64 {
        self.hash64()
    }
}

#[derive(Debug)]
pub(crate) struct GrantEntry {
    pub(crate) cached: Arc<CachedGrant>,
    pub(crate) fresh_until: Timestamp,
}

/// Where a fingerprint points, and its refresh state. A refresh
/// revalidates one request's mapping and its grant together, so the ticket
/// belongs to the fingerprint.
#[derive(Debug)]
pub(crate) struct FpEntry {
    pub(crate) key: Arc<GrantKey>,
    pub(crate) fresh_until: Timestamp,
    /// A [`Refresh`] ticket is out for this entry.
    pub(crate) refreshing: bool,
    /// Tells this entry from a later one under the same fingerprint.
    pub(crate) generation: u64,
}

/// What a lookup found.
#[derive(Debug)]
pub enum Lookup {
    /// A fresh grant: continue on the worker.
    Fresh(Arc<CachedGrant>),
    /// A grant or fingerprint past its fresh time, still within its stale
    /// window: continue on the worker. `refresh` is `Some` for exactly one
    /// lookup at a time per fingerprint; spawn [`Cache::refresh`] with it.
    Stale {
        /// The grant to serve now.
        grant: Arc<CachedGrant>,
        /// The background refresh to start, if this lookup is the one.
        refresh: Option<Refresh>,
    },
    /// Refused within the last [`NEGATIVE_TTL`]: answer 403 without asking.
    Refused(Refusal),
    /// Nothing usable: resolve.
    Miss,
}

pub(crate) struct Inner {
    pub(crate) config: CacheConfig,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) key_sets: RwLock<KeySets>,
    pub(crate) fingerprints: Sharded<FpKey, FpEntry>,
    pub(crate) grants: Sharded<Arc<GrantKey>, GrantEntry>,
    pub(crate) negatives: Sharded<FpKey, Refusal>,
    pub(crate) counters: Counters,
    generations: AtomicU64,
    pub(crate) flights: crate::flight::Flights,
    pub(crate) hasher: RandomState,
}

impl std::fmt::Debug for Inner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cache")
            .field("config", &self.config)
            .field("grants", &self.grants.len())
            .finish_non_exhaustive()
    }
}

/// The cache. Clones share one cache.
#[derive(Debug, Clone)]
pub struct Cache {
    pub(crate) inner: Arc<Inner>,
}

impl Cache {
    /// An empty cache on `clock`.
    #[must_use]
    pub fn new(config: CacheConfig, clock: Arc<dyn Clock>) -> Self {
        Self {
            inner: Arc::new(Inner {
                config,
                clock,
                key_sets: RwLock::new(KeySets::default()),
                fingerprints: Sharded::new(config.capacity),
                grants: Sharded::new(config.capacity),
                negatives: Sharded::new(config.capacity),
                counters: Counters::default(),
                generations: AtomicU64::new(0),
                flights: crate::flight::Flights::default(),
                hasher: RandomState::new(),
            }),
        }
    }

    pub(crate) fn key_sets(&self) -> RwLockReadGuard<'_, KeySets> {
        self.inner
            .key_sets
            .read()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Look a request up. Allocates nothing and never waits on I/O.
    pub fn lookup<H: HeaderSource + ?Sized>(
        &self,
        namespace: Option<LogicalNamespaceRef<'_>>,
        headers: &H,
    ) -> Lookup {
        let found = self.find(namespace, headers);
        let c = &self.inner.counters;
        let counter = match &found {
            Lookup::Fresh(_) => &c.hits,
            Lookup::Stale { .. } => &c.stale_hits,
            Lookup::Refused(_) => &c.negative_hits,
            Lookup::Miss => &c.misses,
        };
        bump(counter, 1);
        found
    }

    /// [`Cache::lookup`] without counting, for re-reads inside a resolve.
    pub(crate) fn find<H: HeaderSource + ?Sized>(
        &self,
        namespace: Option<LogicalNamespaceRef<'_>>,
        headers: &H,
    ) -> Lookup {
        let now = self.inner.clock.now();
        let sets = self.key_sets();
        for set in sets.sets() {
            let fp = FpKey(fingerprint(namespace, set.names(), headers));
            // Lock order is always fingerprint shard, then grant shard.
            let mut fps = self.inner.fingerprints.shard(fp.prehash());
            let Some(fslot) = fps.get(&fp, now) else {
                continue;
            };
            let f = &mut fslot.value;
            if !f.key.is_for(namespace) {
                continue;
            }
            let mut grants = self.inner.grants.shard(f.key.hash);
            let Some(gslot) = grants.get(&*f.key, now) else {
                continue;
            };
            let g = &gslot.value;
            if now < f.fresh_until && now < g.fresh_until {
                return Lookup::Fresh(Arc::clone(&g.cached));
            }
            let refresh = (!f.refreshing).then(|| {
                f.refreshing = true;
                Refresh {
                    cache: self.clone(),
                    fp,
                    generation: f.generation,
                }
            });
            return Lookup::Stale {
                grant: Arc::clone(&g.cached),
                refresh,
            };
        }
        // Refusals are keyed by the union of every set (the spec says why);
        // with no set known yet, none is cached.
        if !sets.union().is_empty() {
            let fp = FpKey(fingerprint(namespace, sets.union(), headers));
            if let Some(slot) = self.inner.negatives.shard(fp.prehash()).get(&fp, now) {
                return Lookup::Refused(slot.value);
            }
        }
        Lookup::Miss
    }

    /// Store a resolver answer for the request it answered, and return the
    /// grant as cached. A zero TTL is used once and not stored.
    pub fn insert(
        &self,
        headers: &[Header],
        namespace: Option<LogicalNamespace>,
        resolved: Resolved,
    ) -> Arc<CachedGrant> {
        let now = self.inner.clock.now();
        let cap = self.inner.config.ttl_cap;
        let grant_ttl = resolved.grant.ttl.min(cap);
        let fp_ttl = resolved.fingerprint_ttl.min(cap);
        let key = Arc::new(GrantKey::new(
            &self.inner.hasher,
            resolved.tenant.clone(),
            namespace.clone(),
        ));
        let cached = Arc::new(CachedGrant {
            tenant: resolved.tenant,
            logical_namespace: namespace,
            grant: resolved.grant,
        });
        if grant_ttl.is_zero() {
            return cached;
        }
        let fresh_until = now.saturating_add(grant_ttl);
        let entry = GrantEntry {
            cached: Arc::clone(&cached),
            fresh_until,
        };
        let evicted = self.inner.grants.shard(key.hash).insert(
            Arc::clone(&key),
            entry,
            fresh_until.saturating_add(cap),
            now,
        );
        if fp_ttl.is_zero() {
            self.count_evictions(evicted);
            return cached;
        }
        let remembered = self
            .inner
            .key_sets
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .remember(&resolved.key_headers);
        let mut evicted_fp = 0;
        if remembered != Remembered::Full {
            let ns = cached.logical_namespace().map(LogicalNamespace::borrowed);
            let fp = FpKey(fingerprint(ns, resolved.key_headers.names(), headers));
            let fresh_until = now.saturating_add(fp_ttl);
            let entry = FpEntry {
                key,
                fresh_until,
                refreshing: false,
                generation: self.inner.generations.fetch_add(1, Ordering::Relaxed),
            };
            evicted_fp = self.inner.fingerprints.shard(fp.prehash()).insert(
                fp,
                entry,
                fresh_until.saturating_add(cap),
                now,
            );
        }
        self.count_evictions(evicted + evicted_fp);
        cached
    }

    pub(crate) fn count_evictions(&self, n: u64) {
        bump(&self.inner.counters.evictions, n);
    }

    /// The counters so far.
    #[must_use]
    pub fn stats(&self) -> CacheStats {
        self.inner.counters.snapshot()
    }

    /// Entries in the grant map, live or not yet swept.
    #[must_use]
    pub fn grants_len(&self) -> usize {
        self.inner.grants.len()
    }
}

#[cfg(test)]
#[path = "cache_tests.rs"]
pub(crate) mod tests;
