//! Buffers reused per thread, so that a cache hit allocates nothing once a
//! worker has served a few requests.
//!
//! Each Envoy worker is one thread and keeps its own free lists: taking and
//! returning a buffer touches no lock and no atomic, and no worker waits on
//! another. A buffer dropped on another thread (ext_proc moves tasks between
//! threads) joins that thread's lists instead, which is still correct. The
//! lists are bounded twice: [`KEEP`] buffers each, and no buffer larger than
//! [`MAX_KEPT_BYTES`], so one huge request cannot pin its memory to a
//! worker. A kept buffer is never shrunk and lives as long as its thread:
//! at most `KEEP * MAX_KEPT_BYTES` (1 MiB) a list, three lists a thread.
//! Real request headers are a few KiB, so the lists hold far less.

use std::cell::RefCell;

/// Free buffers kept per list and thread.
pub(crate) const KEEP: usize = 64;

/// A buffer whose capacity is over this, in bytes, is freed, not kept.
pub(crate) const MAX_KEPT_BYTES: usize = 16 << 10;

/// A free list of `Vec<T>` per thread.
pub(crate) struct Pool<T: 'static> {
    free: &'static std::thread::LocalKey<RefCell<Vec<Vec<T>>>>,
}

impl<T: 'static> Pool<T> {
    pub(crate) const fn new(free: &'static std::thread::LocalKey<RefCell<Vec<Vec<T>>>>) -> Self {
        Self { free }
    }

    /// An empty buffer with room for at least `n` items.
    pub(crate) fn take(&self, n: usize) -> Vec<T> {
        let mut v = self
            .free
            .try_with(|f| f.try_borrow_mut().ok().and_then(|mut f| f.pop()))
            .ok()
            .flatten()
            .unwrap_or_default();
        v.reserve(n);
        v
    }

    /// Give `v` back for reuse, unless the lists are full or it is large.
    pub(crate) fn give(&self, mut v: Vec<T>) {
        if v.capacity() == 0 || v.capacity() * size_of::<T>() > MAX_KEPT_BYTES {
            return;
        }
        v.clear();
        let _ = self.free.try_with(|f| {
            if let Ok(mut f) = f.try_borrow_mut()
                && f.len() < KEEP
            {
                f.push(v);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        static FREE: RefCell<Vec<Vec<u64>>> = const { RefCell::new(Vec::new()) };
    }
    static POOL: Pool<u64> = Pool::new(&FREE);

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
