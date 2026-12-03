//! The cache: a request's fingerprint to the grant the resolver gave it.
//!
//! A lookup digests the request once per known `key_headers` set and
//! returns the grant stored under that fingerprint, behind an `Arc`. Each
//! fingerprint holds its own grant (ADR 0034): two callers of one tenant,
//! or one caller's read and write, never share an answer. Nothing on that
//! path allocates or awaits.

use std::hash::{BuildHasher, RandomState};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::Duration;

use tpx_core::{
    Clock, Fingerprint, Header, LogicalNamespace, LogicalNamespaceRef, Refusal, Resolved, Route,
};

use crate::fingerprint::{
    HeaderSource, KeySets, Remembered, RouteClass, fingerprint, refusal_fingerprint,
};
pub use crate::keys::CachedGrant;
pub(crate) use crate::keys::{FpEntry, FpKey};
use crate::refresh::Refresh;
use crate::shard::{Prehashed, Sharded};
use crate::stats::{CacheStats, Counters, LookupKind, bump};

/// How long a refusal is remembered (ADR 0006): long enough to absorb a
/// retry storm, short enough that a fix on the resolver shows quickly.
pub const NEGATIVE_TTL: Duration = Duration::from_secs(5);

/// Sizes and caps. The defaults suit one Envoy with many tenants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CacheConfig {
    /// Entries per map (fingerprints with their grants, refusals), split
    /// over 64 shards.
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
    pub(crate) key_sets: crate::key_view::SharedKeySets,
    pub(crate) fingerprints: Sharded<FpKey, FpEntry>,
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
            .field("grants", &self.fingerprints.len())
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
                key_sets: crate::key_view::SharedKeySets::default(),
                fingerprints: Sharded::new(config.capacity),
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

    /// Run `f` on the key-header sets; on a warm thread it writes no
    /// shared memory (P19, M7).
    pub(crate) fn with_key_sets<T>(&self, f: impl FnOnce(&KeySets) -> T) -> T {
        self.inner.key_sets.with(f)
    }

    /// Look a request for `route` up. Allocates nothing and never waits on
    /// I/O.
    pub fn lookup<H: HeaderSource + ?Sized>(
        &self,
        route: Route,
        namespace: Option<LogicalNamespaceRef<'_>>,
        headers: &H,
    ) -> Lookup {
        let found = self.find(route, namespace, headers);
        self.inner.counters.lookup(match &found {
            Lookup::Fresh(_) => LookupKind::Hit,
            Lookup::Stale { .. } => LookupKind::Stale,
            Lookup::Refused(_) => LookupKind::Negative,
            Lookup::Miss => LookupKind::Miss,
        });
        found
    }

    /// [`Cache::lookup`] without counting, for re-reads inside a resolve.
    pub(crate) fn find<H: HeaderSource + ?Sized>(
        &self,
        route: Route,
        namespace: Option<LogicalNamespaceRef<'_>>,
        headers: &H,
    ) -> Lookup {
        self.with_key_sets(|sets| self.find_in(sets, route, namespace, headers))
    }

    /// [`Cache::find`] against `sets`.
    fn find_in<H: HeaderSource + ?Sized>(
        &self,
        sets: &KeySets,
        route: Route,
        namespace: Option<LogicalNamespaceRef<'_>>,
        headers: &H,
    ) -> Lookup {
        let now = self.inner.clock.now();
        let class = RouteClass::of(route);
        for set in sets.sets() {
            let fp = self.fp_key(fingerprint(class, namespace, set.names(), headers));
            let mut fps = self.inner.fingerprints.shard(fp.prehash());
            let Some(fslot) = fps.get(&fp, now) else {
                continue;
            };
            let f = &mut fslot.value;
            if !f.cached.is_for(namespace) {
                continue;
            }
            // A fingerprint stands for a client credential and is bounded by
            // its expiry, so past its TTL it is served only while the
            // resolver cannot answer (the spec says why).
            if now >= f.fresh_until && !self.inner.resolver_down.load(Ordering::Relaxed) {
                continue;
            }
            if now < f.fresh_until && now < f.grant_fresh_until {
                return Lookup::Fresh(Arc::clone(&f.cached));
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
                grant: Arc::clone(&f.cached),
                refresh,
            };
        }
        // Refusals are keyed by the union of every set (the spec says why)
        // and by the route; with no set known yet, none is cached.
        if !sets.union().is_empty() {
            let fp = self.fp_key(refusal_fingerprint(route, namespace, sets.union(), headers));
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
        route: Route,
        headers: &[Header],
        namespace: Option<LogicalNamespace>,
        resolved: Resolved,
    ) -> Arc<CachedGrant> {
        self.insert_since(self.epoch(), route, headers, namespace, resolved)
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
    /// to its caller but not stored, and one that runs while it is being
    /// stored takes it out again.
    pub(crate) fn insert_since(
        &self,
        epoch: u64,
        route: Route,
        headers: &[Header],
        namespace: Option<LogicalNamespace>,
        resolved: Resolved,
    ) -> Arc<CachedGrant> {
        let now = self.inner.clock.now();
        let cap = self.inner.config.ttl_cap;
        let grant_ttl = resolved.grant.ttl.min(cap);
        let fp_ttl = resolved.fingerprint_ttl.min(cap);
        let cached = Arc::new(CachedGrant {
            tenant: resolved.tenant,
            logical_namespace: namespace,
            grant: resolved.grant,
        });
        // A grant is found only through its fingerprint, so with either TTL
        // zero there is nothing to keep. An invalidation since `epoch` is
        // handled after the insert, under the shard lock: one check, and the
        // one every stale answer goes through.
        if grant_ttl.is_zero() || fp_ttl.is_zero() {
            return cached;
        }
        let remembered = self.inner.key_sets.remember(&resolved.key_headers);
        if remembered == Remembered::Full {
            return cached;
        }
        let ns = cached.logical_namespace().map(LogicalNamespace::borrowed);
        let fp = self.fp_key(fingerprint(
            RouteClass::of(route),
            ns,
            resolved.key_headers.names(),
            headers,
        ));
        let fresh_until = now.saturating_add(fp_ttl);
        let grant_fresh_until = now.saturating_add(grant_ttl);
        let generation = self.inner.generations.fetch_add(1, Ordering::Relaxed);
        let entry = FpEntry {
            cached: Arc::clone(&cached),
            fresh_until,
            grant_fresh_until,
            refreshing: false,
            generation,
        };
        // Each is then stale for up to one more cap; past the first end of
        // the two the entry is gone.
        let dead_at = fresh_until.min(grant_fresh_until).saturating_add(cap);
        let mut shard = self.inner.fingerprints.shard(fp.prehash());
        let evicted = shard.insert(fp, entry, dead_at, now);
        // An invalidation since the resolve started may have swept before
        // this entry landed: take it out again.
        if self.epoch() != epoch
            && shard
                .peek_mut(&fp)
                .is_some_and(|s| s.value.generation == generation)
        {
            shard.remove(&fp);
        }
        drop(shard);
        self.count_evictions(evicted);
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

    /// Grants held (one per fingerprint), live or not yet swept.
    #[must_use]
    pub fn grants_len(&self) -> usize {
        self.inner.fingerprints.len()
    }
}

#[cfg(test)]
#[path = "cache_tests.rs"]
pub(crate) mod tests;

#[cfg(test)]
#[path = "caller_tests.rs"]
mod caller_tests;
