//! Counters (docs/standards/observability.md), read as one snapshot for P07
//! to export. Relaxed atomics: each is a tally, not a synchronisation point.

use std::sync::atomic::{AtomicU64, Ordering};

/// The cache's counters since it was made.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CacheStats {
    /// Lookups that found a fresh grant.
    pub hits: u64,
    /// Lookups that served a stale grant.
    pub stale_hits: u64,
    /// Lookups that found nothing.
    pub misses: u64,
    /// Lookups answered by a remembered refusal.
    pub negative_hits: u64,
    /// Resolves that waited on another caller's resolve instead of their own.
    pub joins: u64,
    /// Live entries evicted to make room.
    pub evictions: u64,
    /// Background refreshes the resolver could not answer.
    pub refresh_errors: u64,
}

#[derive(Debug, Default)]
pub(crate) struct Counters {
    pub(crate) hits: AtomicU64,
    pub(crate) stale_hits: AtomicU64,
    pub(crate) misses: AtomicU64,
    pub(crate) negative_hits: AtomicU64,
    pub(crate) joins: AtomicU64,
    pub(crate) evictions: AtomicU64,
    pub(crate) refresh_errors: AtomicU64,
}

pub(crate) fn bump(c: &AtomicU64, n: u64) {
    if n > 0 {
        c.fetch_add(n, Ordering::Relaxed);
    }
}

impl Counters {
    pub(crate) fn snapshot(&self) -> CacheStats {
        let get = |c: &AtomicU64| c.load(Ordering::Relaxed);
        CacheStats {
            hits: get(&self.hits),
            stale_hits: get(&self.stale_hits),
            misses: get(&self.misses),
            negative_hits: get(&self.negative_hits),
            joins: get(&self.joins),
            evictions: get(&self.evictions),
            refresh_errors: get(&self.refresh_errors),
        }
    }
}
