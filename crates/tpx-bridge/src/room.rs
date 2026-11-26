//! Room left in the spool (P16, H2 of the review). The builder records the
//! spool's size after every append and checkpoint; a capture stream is
//! refused at its headers while the spool is within a margin of its
//! limit, so the filter answers 503 before turbopuffer sees the write
//! instead of the capture being dropped after it (ADR 0031).

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// The spool's size, shared between the builder and the receivers.
#[derive(Debug, Clone)]
pub struct Room {
    bytes: Arc<AtomicU64>,
    limit: u64,
}

impl Room {
    /// Room in a spool of `max_bytes`, keeping `margin` free for what is
    /// already admitted: streams are refused once the spool holds more
    /// than `max_bytes - margin`. The margin is capped at a quarter of the
    /// spool, so a small spool still takes writes.
    #[must_use]
    pub fn new(max_bytes: u64, margin: u64, bytes: u64) -> Self {
        let margin = margin.min(max_bytes / 4);
        Self {
            bytes: Arc::new(AtomicU64::new(bytes)),
            limit: max_bytes - margin,
        }
    }

    /// A spool that never fills, for tests of the receivers.
    #[must_use]
    pub fn unbounded() -> Self {
        Self::new(u64::MAX, 0, 0)
    }

    /// The spool now holds `bytes`.
    pub fn set(&self, bytes: u64) {
        self.bytes.store(bytes, Ordering::Relaxed);
    }

    /// The spool refused an append for lack of room.
    pub fn full(&self) {
        self.bytes
            .fetch_max(self.limit.saturating_add(1), Ordering::Relaxed);
    }

    /// Whether a new capture stream may be admitted.
    #[must_use]
    pub fn has_room(&self) -> bool {
        self.bytes.load(Ordering::Relaxed) <= self.limit
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_margin_is_kept_and_capped_at_a_quarter() {
        let r = Room::new(100, 10, 0);
        assert!(r.has_room());
        r.set(90);
        assert!(r.has_room());
        r.set(91);
        assert!(!r.has_room());
        r.set(10);
        assert!(r.has_room());
        r.full();
        assert!(!r.has_room(), "a refused append fills it");
        let small = Room::new(100, 1 << 30, 75);
        assert!(small.has_room(), "a margin over the spool is capped");
        small.set(76);
        assert!(!small.has_room());
        assert!(Room::unbounded().has_room());
    }
}
