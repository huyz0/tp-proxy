//! A map split into [`SHARDS`] locked shards, each bounded by entry count.
//!
//! Every slot has a deadline after which it is dead and a last-used time.
//! Inserting a new key sweeps the dead slots once the shard has grown an
//! eighth past what was live at the last sweep, so a shard holds about its
//! live slots whatever its capacity: tenants that come once and go do not
//! pile up until it is full. A full shard that is still full after the
//! sweep evicts the least recently used slot: eviction, never refusal.
//! Eviction scans one shard, `capacity / SHARDS` slots, and happens only on a
//! miss's insert, which already waited for the resolver.

use std::collections::HashMap;
use std::hash::{BuildHasher, Hash, Hasher};
use std::sync::{Mutex, MutexGuard, PoisonError};

use tpx_core::Timestamp;

/// Shards per map. A power of two, so a shard index is a mask.
pub(crate) const SHARDS: usize = 64;

/// A key that already carries a well-mixed hash: a fingerprint (SHA-256) or
/// a grant key hashed once when it was made. Lookups then cost no hashing.
pub(crate) trait Prehashed: Eq + Hash + Clone {
    /// The precomputed hash.
    fn prehash(&self) -> u64;
}

/// Passes a [`Prehashed`] key's hash straight through.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct PassThrough;

/// See [`PassThrough`].
#[derive(Debug, Default)]
pub(crate) struct PassThroughHasher(u64);

impl Hasher for PassThroughHasher {
    fn finish(&self) -> u64 {
        self.0
    }

    // Only `write_u64` is used by `Prehashed` keys' `Hash` impls; anything
    // else is folded in so the hasher stays correct if that ever changes.
    fn write(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.0 = self.0.rotate_left(8) ^ u64::from(*b);
        }
    }

    fn write_u64(&mut self, n: u64) {
        self.0 ^= n;
    }
}

impl BuildHasher for PassThrough {
    type Hasher = PassThroughHasher;

    fn build_hasher(&self) -> PassThroughHasher {
        PassThroughHasher::default()
    }
}

/// One stored value.
#[derive(Debug)]
pub(crate) struct Slot<V> {
    /// The value.
    pub(crate) value: V,
    /// Dead at and after this instant.
    pub(crate) dead_at: Timestamp,
    /// Last read or write, for eviction.
    pub(crate) used_at: Timestamp,
}

/// The slack over the live slots before a sweep, so a shard with few
/// slots does not sweep on every insert.
const SWEEP_SLACK: usize = 2;

/// One shard: a map and its bound.
#[derive(Debug)]
pub(crate) struct Shard<K, V> {
    map: HashMap<K, Slot<V>, PassThrough>,
    capacity: usize,
    /// The size at which the next insert of a new key sweeps the dead
    /// slots: an eighth over what was live at the last sweep, so a shard
    /// holds about its live slots and a sweep's cost is spread over the
    /// inserts before it.
    sweep_at: usize,
}

impl<K: Prehashed, V> Shard<K, V> {
    /// An empty shard holding at most `capacity` slots.
    pub(crate) fn new(capacity: usize) -> Self {
        Self {
            map: HashMap::with_hasher(PassThrough),
            capacity,
            sweep_at: SWEEP_SLACK,
        }
    }

    /// The live slot for `key`, marked used. A dead one is removed.
    pub(crate) fn get<Q>(&mut self, key: &Q, now: Timestamp) -> Option<&mut Slot<V>>
    where
        K: std::borrow::Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        let dead = self.map.get(key).is_some_and(|s| s.dead_at <= now);
        if dead {
            self.map.remove(key);
            return None;
        }
        let slot = self.map.get_mut(key)?;
        slot.used_at = now;
        Some(slot)
    }

    /// Store `value` until `dead_at`. Returns how many live slots were
    /// evicted to make room (zero or one).
    pub(crate) fn insert(&mut self, key: K, value: V, dead_at: Timestamp, now: Timestamp) -> u64 {
        let mut evicted = 0;
        let len = self.map.len();
        if len >= self.sweep_at.min(self.capacity) && !self.map.contains_key(&key) {
            self.map.retain(|_, s| s.dead_at > now);
            let live = self.map.len();
            self.sweep_at = live + live / 8 + SWEEP_SLACK;
            if live >= self.capacity {
                let oldest = self
                    .map
                    .iter()
                    .min_by_key(|(_, s)| s.used_at)
                    .map(|(k, _)| k.clone());
                if let Some(k) = oldest {
                    self.map.remove(&k);
                    evicted = 1;
                }
            }
        }
        self.map.insert(
            key,
            Slot {
                value,
                dead_at,
                used_at: now,
            },
        );
        evicted
    }

    /// The slot for `key`, live or dead, without marking it used.
    pub(crate) fn peek_mut<Q>(&mut self, key: &Q) -> Option<&mut Slot<V>>
    where
        K: std::borrow::Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        self.map.get_mut(key)
    }

    /// Remove `key`.
    pub(crate) fn remove<Q>(&mut self, key: &Q) -> Option<V>
    where
        K: std::borrow::Borrow<Q>,
        Q: Hash + Eq + ?Sized,
    {
        self.map.remove(key).map(|s| s.value)
    }

    /// Keep only the slots `keep` accepts.
    pub(crate) fn retain(&mut self, mut keep: impl FnMut(&K, &V) -> bool) {
        self.map.retain(|k, s| keep(k, &s.value));
    }

    /// Slots held, live or not yet swept.
    #[must_use]
    pub(crate) fn len(&self) -> usize {
        self.map.len()
    }
}

/// [`SHARDS`] shards, chosen by the top bits of the key's hash.
#[derive(Debug)]
pub(crate) struct Sharded<K, V> {
    shards: Box<[Mutex<Shard<K, V>>]>,
}

impl<K: Prehashed, V> Sharded<K, V> {
    /// Room for at least `capacity` entries in all, and at least one per
    /// shard.
    #[must_use]
    pub(crate) fn new(capacity: usize) -> Self {
        let per = capacity.div_ceil(SHARDS).max(1);
        let shards = (0..SHARDS).map(|_| Mutex::new(Shard::new(per))).collect();
        Self { shards }
    }

    /// The shard that holds keys with hash `hash`.
    pub(crate) fn shard(&self, hash: u64) -> MutexGuard<'_, Shard<K, V>> {
        // The top six bits; the map inside uses the low bits.
        #[allow(clippy::cast_possible_truncation)]
        let i = (hash >> 58) as usize % SHARDS;
        // A panic while holding a shard leaves a map that is still a valid
        // map; recover it rather than poisoning every later request.
        self.shards[i]
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// Run `f` on every shard in turn.
    pub(crate) fn each(&self, mut f: impl FnMut(&mut Shard<K, V>)) {
        for s in &self.shards {
            f(&mut s.lock().unwrap_or_else(PoisonError::into_inner));
        }
    }

    /// Slots held in all shards.
    #[must_use]
    pub(crate) fn len(&self) -> usize {
        let mut n = 0;
        self.each(|s| n += s.len());
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, PartialEq, Eq, Hash, Clone, Copy)]
    struct K(u64);

    impl Prehashed for K {
        fn prehash(&self) -> u64 {
            self.0
        }
    }

    const fn t(n: u64) -> Timestamp {
        Timestamp::from_nanos(n)
    }

    fn shard(cap: usize) -> Shard<K, &'static str> {
        Shard::new(cap)
    }

    /// Tenants that come once and go: dead slots are swept long before the
    /// shard fills, so it holds about what is live, not its capacity; and
    /// not on every insert, which would scan the shard each time.
    #[test]
    fn churn_keeps_a_shard_near_its_live_slots_not_its_capacity() {
        const LIVE: u64 = 800;
        let mut s = shard(10_000);
        let mut most = 0;
        for i in 0..20_000 {
            s.insert(K(i), "x", t(i + LIVE), t(i));
            most = most.max(s.len());
        }
        let live = usize::try_from(LIVE).unwrap();
        assert!(
            most <= live + live / 8 + SWEEP_SLACK + 1,
            "held {most} for {live} live"
        );
        assert!(most > live + live / 16, "swept too eagerly: at most {most}");
    }

    #[test]
    fn dead_slots_are_gone_and_reads_mark_use() {
        let mut s = shard(4);
        assert_eq!(s.insert(K(1), "a", t(10), t(0)), 0);
        assert_eq!(s.get(&K(1), t(5)).unwrap().used_at, t(5));
        assert!(s.get(&K(1), t(10)).is_none());
        assert_eq!(s.len(), 0);
        assert!(s.get(&K(2), t(0)).is_none());
    }

    /// P06-AC7: a full shard evicts and stores.
    #[test]
    fn p06_ac7_a_full_shard_evicts_the_least_recently_used_and_stores() {
        let mut s = shard(2);
        s.insert(K(1), "a", t(100), t(0));
        s.insert(K(2), "b", t(100), t(1));
        s.get(&K(1), t(2));
        assert_eq!(s.insert(K(3), "c", t(100), t(3)), 1);
        assert!(s.get(&K(2), t(4)).is_none(), "the least recently used goes");
        assert_eq!(s.get(&K(1), t(4)).unwrap().value, "a");
        assert_eq!(s.get(&K(3), t(4)).unwrap().value, "c");
        // Replacing a key in a full shard evicts nothing.
        assert_eq!(s.insert(K(3), "c2", t(100), t(5)), 0);
        assert_eq!(s.len(), 2);
    }

    #[test]
    fn dead_slots_make_room_before_any_eviction() {
        let mut s = shard(2);
        s.insert(K(1), "a", t(5), t(0));
        s.insert(K(2), "b", t(100), t(0));
        assert_eq!(s.insert(K(3), "c", t(100), t(6)), 0);
        assert_eq!(s.get(&K(2), t(7)).unwrap().value, "b");
        assert_eq!(s.remove(&K(3)), Some("c"));
        assert_eq!(s.remove(&K(3)), None);
        assert_eq!(s.peek_mut(&K(2)).unwrap().used_at, t(7));
        assert!(s.peek_mut(&K(3)).is_none());
        s.retain(|_, v| *v != "b");
        assert_eq!(s.len(), 0);
    }

    #[test]
    fn a_slot_dead_at_this_instant_makes_room_rather_than_a_live_one() {
        let mut s = shard(2);
        s.insert(K(1), "dies at 10", t(10), t(5));
        s.insert(K(2), "older but live", t(100), t(1));
        assert_eq!(s.insert(K(3), "c", t(100), t(10)), 0);
        assert_eq!(s.get(&K(2), t(10)).unwrap().value, "older but live");
    }

    #[test]
    fn sharded_maps_spread_by_the_top_bits_and_count() {
        let m: Sharded<K, u8> = Sharded::new(1);
        let low = K(1);
        let high = K(u64::MAX);
        m.shard(low.prehash()).insert(low, 1, t(10), t(0));
        m.shard(high.prehash()).insert(high, 2, t(10), t(0));
        assert_eq!(m.len(), 2, "one per shard, so neither evicts the other");
        assert!(m.shard(high.prehash()).get(&low, t(1)).is_none());
    }

    #[test]
    fn the_pass_through_hasher_folds_bytes_too() {
        let mut h = PassThrough.build_hasher();
        h.write_u64(7);
        assert_eq!(h.finish(), 7);
        let mut h = PassThrough.build_hasher();
        h.write(&[1, 2]);
        assert_eq!(h.finish(), 0x0102);
    }
}
