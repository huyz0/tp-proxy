//! Buffers reused per thread, so that a cache hit allocates nothing once a
//! worker has served a few requests.
//!
//! Each Envoy worker is one thread and keeps its own free lists: taking and
//! returning a buffer touches no lock and no atomic, and no worker waits on
//! another. A buffer dropped on another thread (ext_proc moves tasks between
//! threads) joins that thread's lists instead, which is still correct. The
//! lists are bounded twice: [`KEEP`] buffers each, and no buffer larger than
//! [`MAX_KEPT_BYTES`], so one huge request cannot pin its memory to a
//! worker. A kept buffer is never shrunk and lives as long as its thread.
//!
//! The lists, and the most a thread keeps on each:
//!
//! | List | Bound |
//! |---|---|
//! | header bytes, header spans, rewritten paths | `KEEP * MAX_KEPT_BYTES`, 1 MiB each |
//! | tenant ids (`sources.rs`) | 64 of at most 256 bytes, 16 KiB |
//! | scanner buffers, rebuilt events (`body.rs`) | 16 of at most 64 KiB, 1 MiB each |
//!
//! That is about 5 MiB a thread at most. The encryption member memo
//! (`encryption.rs`) adds at most 64 members of 4 KiB with their keys,
//! about 512 KiB. Real requests keep far less: headers are a few KiB.

use std::cell::RefCell;

/// Free buffers kept per list and thread.
pub(crate) const KEEP: usize = 64;

/// A buffer whose capacity is over this, in bytes, is freed, not kept.
pub(crate) const MAX_KEPT_BYTES: usize = 16 << 10;

/// What a free list can keep: something emptied for reuse, whose capacity
/// in bytes bounds what keeping it costs.
pub(crate) trait Reuse {
    /// The bytes its capacity holds.
    fn held_bytes(&self) -> usize;
    /// Empty it for the next user, keeping its capacity.
    fn reset(&mut self);
}

impl<T> Reuse for Vec<T> {
    fn held_bytes(&self) -> usize {
        self.capacity() * size_of::<T>()
    }
    fn reset(&mut self) {
        self.clear();
    }
}

/// A free list of `T` per thread.
pub(crate) struct Pool<T: 'static> {
    free: &'static std::thread::LocalKey<RefCell<Vec<T>>>,
    keep: usize,
    max_bytes: usize,
}

impl<T: Reuse + 'static> Pool<T> {
    /// A list bounded by [`KEEP`] and [`MAX_KEPT_BYTES`].
    pub(crate) const fn new(free: &'static std::thread::LocalKey<RefCell<Vec<T>>>) -> Self {
        Self::bounded(free, KEEP, MAX_KEPT_BYTES)
    }

    /// A list of at most `keep` items of at most `max_bytes` each.
    pub(crate) const fn bounded(
        free: &'static std::thread::LocalKey<RefCell<Vec<T>>>,
        keep: usize,
        max_bytes: usize,
    ) -> Self {
        Self {
            free,
            keep,
            max_bytes,
        }
    }

    /// A kept item, if the list has one.
    pub(crate) fn pop(&self) -> Option<T> {
        self.free
            .try_with(|f| f.try_borrow_mut().ok().and_then(|mut f| f.pop()))
            .ok()
            .flatten()
    }

    /// Give `v` back for reuse, unless the list is full or `v` holds
    /// nothing or too much.
    pub(crate) fn give(&self, mut v: T) {
        let held = v.held_bytes();
        if held == 0 || held > self.max_bytes {
            return;
        }
        v.reset();
        let _ = self.free.try_with(|f| {
            if let Ok(mut f) = f.try_borrow_mut()
                && f.len() < self.keep
            {
                f.push(v);
            }
        });
    }
}

impl<T: 'static> Pool<Vec<T>> {
    /// An empty buffer with room for at least `n` items.
    pub(crate) fn take(&self, n: usize) -> Vec<T> {
        let mut v = self.pop().unwrap_or_default();
        v.reserve(n);
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        static FREE: RefCell<Vec<Vec<u64>>> = const { RefCell::new(Vec::new()) };
    }
    static POOL: Pool<Vec<u64>> = Pool::new(&FREE);

    #[test]
    fn a_given_buffer_comes_back_empty_with_its_room() {
        let mut v = POOL.take(10);
        v.extend(0..10);
        let at = v.as_ptr();
        POOL.give(v);
        let again = POOL.take(5);
        assert!(again.is_empty());
        assert_eq!(again.as_ptr(), at);
        assert!(again.capacity() >= 10);
    }

    #[test]
    fn large_and_empty_buffers_are_not_kept_and_the_list_is_bounded() {
        POOL.give(Vec::new());
        POOL.give(Vec::with_capacity(MAX_KEPT_BYTES / 8 + 1));
        assert_eq!(FREE.with_borrow(Vec::len), 0);
        for _ in 0..KEEP + 5 {
            POOL.give(Vec::with_capacity(4));
        }
        assert_eq!(FREE.with_borrow(Vec::len), KEEP);
    }

    #[test]
    fn each_thread_has_its_own_list() {
        POOL.give(Vec::with_capacity(4));
        let other = std::thread::spawn(|| FREE.with_borrow(Vec::len))
            .join()
            .unwrap();
        assert_eq!(other, 0);
    }
}
