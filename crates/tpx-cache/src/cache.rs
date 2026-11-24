//! The cache: fingerprint to tenant, and `(tenant, namespace)` to grant.
//!
//! A lookup digests the request once per known `key_headers` set, finds the
//! grant key the fingerprint maps to, and returns the grant behind an `Arc`.
//! Nothing on that path allocates or awaits.

use std::hash::{BuildHasher, RandomState};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard};
use std::time::Duration;

use tpx_core::{
    Clock, Fingerprint, Header, LogicalNamespace, LogicalNamespaceRef, Refusal, Resolved,
};

use crate::fingerprint::{HeaderSource, KeySets, Remembered, fingerprint};
pub use crate::keys::CachedGrant;
pub(crate) use crate::keys::{FpEntry, FpKey, GrantEntry, GrantKey};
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
    /// The last resolve or refresh could not reach the resolver.
    resolver_down: AtomicBool,
    /// Bumped by every invalidation.
    pub(crate) epoch: AtomicU64,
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
                resolver_down: AtomicBool::new(false),
                epoch: AtomicU64::new(0),
                generations: AtomicU64::new(0),
                flights: crate::flight::Flights::default(),
                hasher: RandomState::new(),
            }),
        }
    }

    /// `fp` as a map key, hashed with this cache's key.
    pub(crate) fn fp_key(&self, fp: Fingerprint) -> FpKey {
        let b = fp.as_bytes();
        let first = u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
        FpKey {
            fp,
            hash: self.inner.hasher.hash_one(first),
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
            let fp = self.fp_key(fingerprint(namespace, set.names(), headers));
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
            // A fingerprint stands for a client credential and is bounded by
            // its expiry, so past its TTL it is served only while the
            // resolver cannot answer (the spec says why).
            if now >= f.fresh_until && !self.inner.resolver_down.load(Ordering::Relaxed) {
                continue;
            }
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
            let fp = self.fp_key(fingerprint(namespace, sets.union(), headers));
            if let Some(slot) = self.inner.negatives.shard(fp.prehash()).get(&fp, now) {
                return Lookup::Refused(slot.value);
            }
        }
        Lookup::Miss
    }

    /// Store a resolver answer for the request it answered, and return the
    /// grant as cached. A zero TTL is used once and not stored.
    #[allow(clippy::must_use_candidate)] // filling a cache is reason enough to call it
    pub fn insert(
        &self,
        headers: &[Header],
        namespace: Option<LogicalNamespace>,
        resolved: Resolved,
    ) -> Arc<CachedGrant> {
        self.insert_since(self.epoch(), headers, namespace, resolved)
    }

    /// The invalidation epoch; a resolve captures it before asking.
    #[must_use]
    pub(crate) fn epoch(&self) -> u64 {
        self.inner.epoch.load(Ordering::SeqCst)
    }

    /// Note whether the resolver last answered or could not be reached.
    pub(crate) fn set_resolver_down(&self, down: bool) {
        self.inner.resolver_down.store(down, Ordering::Relaxed);
    }

    /// [`Cache::insert`] for an answer asked for at `epoch`. If an
    /// invalidation ran since, the answer may predate it: it is returned
    /// to its caller but not stored.
    pub(crate) fn insert_since(
        &self,
        epoch: u64,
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
        if grant_ttl.is_zero() || self.epoch() != epoch {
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
            let fp = self.fp_key(fingerprint(ns, resolved.key_headers.names(), headers));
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
