//! The key-header sets as each thread sees them (P19, M7 of the review).
//!
//! Every lookup needs the sets, and they change only when a resolver answer
//! brings one not seen before. A read lock taken per lookup writes the
//! lock's word, a line every worker shares, and that tripled a hit at four
//! threads (`docs/product/perf/contention.md`). So each thread keeps its own
//! `Arc` of the sets with the version it was taken at, and a lookup only
//! loads the version: a read, which leaves the line shared. The lock is
//! taken again only after a change.

use std::cell::RefCell;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, PoisonError, RwLock};

use tpx_core::KeyHeaders;

use crate::fingerprint::{KeySets, Remembered};

/// Ids for [`SharedKeySets`], so a thread's copy is never taken for
/// another cache's, even one at the same address after a drop.
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

thread_local! {
    /// This thread's copy: the cache's id, the version, the sets.
    static LOCAL: RefCell<Option<(u64, u64, Arc<KeySets>)>> = const { RefCell::new(None) };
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
    /// Run `f` on the current sets. On a thread whose copy is current, it
    /// writes no shared memory.
    pub(crate) fn with<T>(&self, f: impl FnOnce(&KeySets) -> T) -> T {
        // Loaded before the lock: a change after it bumps the version
        // again, so a copy taken newer than its version is only refreshed
        // once more.
        let version = self.version.load(Ordering::Acquire);
        LOCAL.with(|cell| {
            // Never re-entered today; if it ever is, the lock instead of a
            // panic.
            let Ok(mut local) = cell.try_borrow_mut() else {
                return f(&self.read());
            };
            let current = matches!(&*local, Some((id, v, _)) if *id == self.id && *v == version);
            if !current {
                *local = Some((self.id, version, self.read()));
            }
            match &*local {
                Some((_, _, sets)) => f(sets),
                None => f(&self.read()),
            }
        })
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
        Arc::clone(&self.sets.read().unwrap_or_else(PoisonError::into_inner))
    }
}

#[cfg(test)]
#[path = "key_view_tests.rs"]
mod tests;
