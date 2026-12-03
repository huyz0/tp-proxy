//! Counters (docs/standards/observability.md), read as one snapshot for P07
//! to export. Relaxed atomics: each is a tally, not a synchronisation point.
//!
//! The four lookup tallies are bumped on every request, so they are striped:
//! each thread adds to its own cache line and a snapshot sums the stripes.
//! One shared atomic made every hit on four threads wait on the others'
//! writes (docs/product/perf/contention.md).

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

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

/// Which lookup tally to bump.
#[derive(Debug, Clone, Copy)]
pub(crate) enum LookupKind {
    Hit = 0,
    Stale = 1,
    Miss = 2,
    Negative = 3,
}

/// Stripes per cache; a thread's stripe is fixed when it first counts.
const STRIPES: usize = 16;

/// One stripe: the four lookup tallies on a cache line of their own.
#[derive(Debug, Default)]
#[repr(align(64))]
struct Stripe([AtomicU64; 4]);

static NEXT_STRIPE: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static STRIPE: Cell<usize> = const { Cell::new(usize::MAX) };
}

/// This thread's stripe index.
fn stripe() -> usize {
    STRIPE.with(|s| {
        let i = s.get();
        if i != usize::MAX {
            return i;
        }
        let i = NEXT_STRIPE.fetch_add(1, Ordering::Relaxed) % STRIPES;
        s.set(i);
        i
    })
}

#[derive(Debug, Default)]
pub(crate) struct Counters {
    lookups: [Stripe; STRIPES],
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
    /// Count one lookup on this thread's stripe.
    pub(crate) fn lookup(&self, kind: LookupKind) {
        if let Some(c) = self
            .lookups
            .get(stripe())
            .and_then(|s| s.0.get(kind as usize))
        {
            c.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn lookups(&self, kind: LookupKind) -> u64 {
        self.lookups
            .iter()
            .filter_map(|s| s.0.get(kind as usize))
            .map(|c| c.load(Ordering::Relaxed))
            .sum()
    }

    pub(crate) fn snapshot(&self) -> CacheStats {
        let get = |c: &AtomicU64| c.load(Ordering::Relaxed);
        CacheStats {
            hits: self.lookups(LookupKind::Hit),
            stale_hits: self.lookups(LookupKind::Stale),
            misses: self.lookups(LookupKind::Miss),
            negative_hits: self.lookups(LookupKind::Negative),
            joins: get(&self.joins),
            evictions: get(&self.evictions),
            refresh_errors: get(&self.refresh_errors),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// P19-AC4: lookups counted on several threads all reach the snapshot.
    #[test]
    fn p19_ac4_striped_lookup_counts_sum_across_threads() {
        let c = Counters::default();
        std::thread::scope(|s| {
            for _ in 0..(STRIPES + 3) {
                s.spawn(|| {
                    for _ in 0..100 {
                        c.lookup(LookupKind::Hit);
                    }
                    c.lookup(LookupKind::Stale);
                    c.lookup(LookupKind::Miss);
                    c.lookup(LookupKind::Negative);
                });
            }
        });
        let n = (STRIPES + 3) as u64;
        let s = c.snapshot();
        assert_eq!(
            (s.hits, s.stale_hits, s.misses, s.negative_hits),
            (100 * n, n, n, n)
        );
    }
}
