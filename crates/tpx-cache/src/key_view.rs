//! The key-header sets as each thread sees them (P19, M7 of the review).
//!
//! Every lookup needs the sets, and they change only when a resolver answer
//! brings one not seen before. A read lock taken per lookup writes the
//! lock's word, a line every worker shares, and that tripled a hit at four
//! threads (`docs/product/perf/contention.md`). So each thread keeps its own
//! `Arc` of the sets with the version it was taken at, and a lookup only
//! loads the version: a read, which leaves the line shared. The lock is
//! taken again only after a change.
//!
//! A thread keeps copies for up to [`SLOTS`] caches, so a worker serving
//! two filter configs (two listeners, or the old and new config during an
//! update) still reads both without the lock.

use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, PoisonError, RwLock};

use tpx_core::KeyHeaders;

use crate::fingerprint::{KeySets, Remembered};

/// Ids for [`SharedKeySets`], so a thread's copy is never taken for
/// another cache's, even one at the same address after a drop.
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

/// Caches a thread keeps a copy for; past that the oldest is replaced.
const SLOTS: usize = 4;

/// One copy: the cache's id, the version, the sets.
type Slot = Option<(u64, u64, Arc<KeySets>)>;

thread_local! {
    /// This thread's copies, most recently refreshed first.
    static LOCAL: RefCell<[Slot; SLOTS]> = const { RefCell::new([None, None, None, None]) };
}

#[cfg(test)]
thread_local! {
    /// Reads under the lock on this thread, for tests.
    static LOCKED_READS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// One cache's key-header sets, published to every thread.
#[derive(Debug)]
pub(crate) struct SharedKeySets {
    id: u64,
    sets: RwLock<Arc<KeySets>>,
    /// Bumped after every change, under the write lock.
    version: AtomicU64,
}

impl Default for SharedKeySets {
    fn default() -> Self {
        Self {
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            sets: RwLock::new(Arc::default()),
            version: AtomicU64::new(0),
        }
    }
}

impl SharedKeySets {
    /// Run `f` once on the current sets. On a thread whose copy is
    /// current, it takes no lock and writes no shared memory. `Fn`, so the
    /// lock can answer on any path where the copy cannot.
    pub(crate) fn with<T>(&self, f: impl Fn(&KeySets) -> T) -> T {
        // Loaded before the lock: a change after it bumps the version
        // again, so a copy taken newer than its version is only refreshed
        // once more.
        let version = self.version.load(Ordering::Acquire);
        // `try_with`: during thread teardown the copies are gone, and the
        // lock answers instead of a panic.
        let done = LOCAL.try_with(|cell| {
            // Never re-entered today; if it ever is, the lock instead of a
            // panic.
            let mut slots = cell.try_borrow_mut().ok()?;
            let at = slots
                .iter()
                .position(|s| matches!(s, Some((id, _, _)) if *id == self.id));
            let current = at
                .and_then(|i| slots.get(i))
                .is_some_and(|s| matches!(s, Some((_, v, _)) if *v == version));
            let i = if current {
                at?
            } else {
                // The fresh copy goes first; the last (or this cache's old
                // one) falls off.
                let end = at.unwrap_or(SLOTS - 1);
                let head = slots.get_mut(..=end)?;
                head.rotate_right(1);
                *head.first_mut()? = Some((self.id, version, self.read()));
                0
            };
            let Some(Some((_, _, sets))) = slots.get(i) else {
                return None;
            };
            // Run on the copy in place: cloning the `Arc` would write its
            // count, a line every thread shares.
            Some(f(sets))
        });
        match done {
            Ok(Some(t)) => t,
            _ => f(&self.read()),
        }
    }

    /// Note a set from a resolver answer. Takes the write lock only for a
    /// set not seen before.
    pub(crate) fn remember(&self, set: &KeyHeaders) -> Remembered {
        let known = self.with(|s| s.sets().contains(set));
        if known {
            return Remembered::Known;
        }
        let mut guard = self.sets.write().unwrap_or_else(PoisonError::into_inner);
        let mut next = KeySets::clone(&guard);
        let r = next.remember(set);
        if r == Remembered::Added {
            *guard = Arc::new(next);
            self.version.fetch_add(1, Ordering::Release);
        }
        r
    }

    fn read(&self) -> Arc<KeySets> {
        #[cfg(test)]
        LOCKED_READS.with(|n| n.set(n.get() + 1));
        Arc::clone(&self.sets.read().unwrap_or_else(PoisonError::into_inner))
    }
}

#[cfg(test)]
#[path = "key_view_tests.rs"]
mod tests;
