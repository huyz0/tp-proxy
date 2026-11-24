//! Time, injected. Pure crates never read the real clock; they take a
//! [`Clock`]. [`SystemClock`] is the one implementation that does, and this
//! file is the one place `xtask sans-io` lets it.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

/// A monotonic instant: nanoseconds since the clock's own origin. Only
/// comparable with timestamps from the same clock. A `u64` of nanoseconds
/// lasts 584 years, and copying one costs nothing on the hot path.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Timestamp(u64);

impl Timestamp {
    /// From nanoseconds since the clock's origin.
    #[must_use]
    pub const fn from_nanos(n: u64) -> Self {
        Self(n)
    }

    /// Nanoseconds since the clock's origin.
    #[must_use]
    pub const fn as_nanos(self) -> u64 {
        self.0
    }

    /// `self + d`, saturating rather than wrapping.
    #[must_use]
    pub fn saturating_add(self, d: Duration) -> Self {
        Self(
            self.0
                .saturating_add(u64::try_from(d.as_nanos()).unwrap_or(u64::MAX)),
        )
    }

    /// How long after `earlier` this is, or zero if it is not after it.
    #[must_use]
    pub const fn saturating_since(self, earlier: Self) -> Duration {
        Duration::from_nanos(self.0.saturating_sub(earlier.0))
    }
}

/// A source of time. `now` is monotonic and used for every TTL and deadline;
/// `wall` is calendar time and used only for timestamps people read, such as
/// a capture record's `captured-at`.
pub trait Clock: Send + Sync {
    /// The current monotonic instant.
    fn now(&self) -> Timestamp;

    /// The current calendar time.
    fn wall(&self) -> SystemTime;
}

/// The real clock. Each instance has its own origin, so build one per process
/// and share it (an `Arc<dyn Clock>` or a reference): timestamps from two
/// `SystemClock`s do not compare.
#[derive(Debug, Clone, Copy)]
pub struct SystemClock {
    origin: Instant,
}

impl SystemClock {
    /// A clock whose origin is now.
    #[must_use]
    #[allow(clippy::disallowed_methods)]
    pub fn new() -> Self {
        Self {
            origin: Instant::now(), // sans-io: allow(the one real monotonic clock)
        }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        let n = self.origin.elapsed().as_nanos(); // sans-io: allow(reads the real monotonic clock)
        Timestamp(u64::try_from(n).unwrap_or(u64::MAX))
    }

    #[allow(clippy::disallowed_methods)]
    fn wall(&self) -> SystemTime {
        SystemTime::now() // sans-io: allow(the one real wall clock)
    }
}

/// A clock that moves only when told to. Starts at monotonic zero and wall
/// time `UNIX_EPOCH` unless set.
#[derive(Debug)]
pub struct FakeClock {
    nanos: AtomicU64,
    wall: Mutex<SystemTime>,
}

impl FakeClock {
    /// Monotonic zero, wall time at the Unix epoch.
    #[must_use]
    pub fn new() -> Self {
        Self::at_wall(SystemTime::UNIX_EPOCH)
    }

    /// Monotonic zero, wall time `wall`.
    #[must_use]
    pub fn at_wall(wall: SystemTime) -> Self {
        Self {
            nanos: AtomicU64::new(0),
            wall: Mutex::new(wall),
        }
    }

    /// Move both clocks forward by `d`.
    pub fn advance(&self, d: Duration) {
        let step = u64::try_from(d.as_nanos()).unwrap_or(u64::MAX);
        let _ = self
            .nanos
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |n| {
                Some(n.saturating_add(step))
            });
        let mut w = self
            .wall
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *w = w.checked_add(d).unwrap_or(*w);
    }
}

impl Default for FakeClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for FakeClock {
    fn now(&self) -> Timestamp {
        Timestamp(self.nanos.load(Ordering::SeqCst))
    }

    fn wall(&self) -> SystemTime {
        *self
            .wall
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fake_clock_moves_only_when_advanced() {
        let c = FakeClock::new();
        assert_eq!(c.now(), Timestamp::from_nanos(0));
        assert_eq!(c.wall(), SystemTime::UNIX_EPOCH);
        c.advance(Duration::from_millis(5));
        assert_eq!(c.now().as_nanos(), 5_000_000);
        assert_eq!(c.wall(), SystemTime::UNIX_EPOCH + Duration::from_millis(5));
        c.advance(Duration::MAX);
        assert_eq!(c.now().as_nanos(), u64::MAX);
        assert_eq!(FakeClock::default().now(), Timestamp::default());
    }

    #[test]
    fn timestamps_saturate() {
        let t = Timestamp::from_nanos(10);
        assert_eq!(t.saturating_add(Duration::from_nanos(5)).as_nanos(), 15);
        assert_eq!(t.saturating_add(Duration::MAX).as_nanos(), u64::MAX);
        assert_eq!(
            t.saturating_since(Timestamp::from_nanos(4)),
            Duration::from_nanos(6)
        );
        assert_eq!(Timestamp::from_nanos(1).saturating_since(t), Duration::ZERO);
    }

    #[test]
    fn system_clock_is_monotonic_and_shared_through_the_trait() {
        let c: &dyn Clock = &SystemClock::default();
        let a = c.now();
        let b = c.now();
        assert!(b >= a);
        assert!(c.wall() > SystemTime::UNIX_EPOCH);
    }
}
