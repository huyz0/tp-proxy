//! The checkpoint: per partition, the offset of the first record not yet
//! finished. Records of different namespaces share a partition and finish
//! out of order, so a partition commits only up to its first open record;
//! one that failed under `on_failure: stop` stays open, so a restart
//! begins at it. Also the window of recent record ids (request ids on a
//! record older than P16) that drops the
//! repeats the bridge can publish after a crash (P09 is at-least-once).

use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};

/// Offsets seen and finished, per partition.
#[derive(Debug, Default)]
pub struct Tracker {
    parts: BTreeMap<i32, Part>,
}

#[derive(Debug, Default)]
struct Part {
    /// One past the highest offset seen.
    next: i64,
    open: BTreeSet<i64>,
}

impl Tracker {
    /// A record was read; it is open until [`Tracker::finish`].
    pub fn seen(&mut self, partition: i32, offset: i64) {
        let p = self.parts.entry(partition).or_default();
        p.open.insert(offset);
        p.next = p.next.max(offset.saturating_add(1));
    }

    /// A record is done with: applied, skipped, ignored, or failed and
    /// skipped.
    pub fn finish(&mut self, partition: i32, offset: i64) {
        if let Some(p) = self.parts.get_mut(&partition) {
            p.open.remove(&offset);
        }
    }

    /// Per partition seen, the offset to resume from.
    #[must_use]
    pub fn committable(&self) -> BTreeMap<i32, i64> {
        self.parts
            .iter()
            .map(|(k, p)| (*k, p.open.first().copied().unwrap_or(p.next)))
            .collect()
    }
}

/// The most recent request ids, at most `cap`.
#[derive(Debug)]
pub struct Window {
    order: VecDeque<String>,
    ids: HashSet<String>,
    cap: usize,
}

impl Window {
    /// A window of `cap` ids (at least 1).
    #[must_use]
    pub fn new(cap: usize) -> Self {
        Self {
            order: VecDeque::new(),
            ids: HashSet::new(),
            cap: cap.max(1),
        }
    }

    /// True the first time `id` is offered while it is in the window.
    pub fn first(&mut self, id: &str) -> bool {
        if self.ids.contains(id) {
            return false;
        }
        if self.order.len() == self.cap
            && let Some(old) = self.order.pop_front()
        {
            self.ids.remove(&old);
        }
        self.order.push_back(id.to_owned());
        self.ids.insert(id.to_owned());
        true
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn a_partition_commits_up_to_its_first_open_record() {
        let mut t = Tracker::default();
        assert!(
            t.committable().is_empty(),
            "nothing seen, nothing committed"
        );
        for o in 10..15 {
            t.seen(0, o);
        }
        t.seen(1, 3);
        t.finish(0, 10);
        t.finish(0, 12);
        t.finish(0, 13);
        assert_eq!(t.committable(), BTreeMap::from([(0, 11), (1, 3)]));
        t.finish(0, 11);
        t.finish(1, 3);
        assert_eq!(t.committable(), BTreeMap::from([(0, 14), (1, 4)]));
        t.finish(0, 14);
        t.finish(7, 1);
        assert_eq!(t.committable(), BTreeMap::from([(0, 15), (1, 4)]));
    }

    #[test]
    fn the_window_forgets_the_oldest_id() {
        let mut w = Window::new(2);
        assert!(w.first("a") && w.first("b"));
        assert!(!w.first("a"));
        assert!(w.first("c"), "a is evicted when c comes in");
        assert!(w.first("a"));
        assert!(!w.first("c"));
        let mut one = Window::new(0);
        assert!(one.first("x") && !one.first("x"));
    }

    proptest! {
        /// Whatever order records finish in, the commit never passes an
        /// open record, and reaches the end once all are finished.
        #[test]
        fn the_commit_never_passes_an_open_record(
            order in Just((0i64..40).collect::<Vec<_>>()).prop_shuffle(),
            keep_open in prop::collection::btree_set(0i64..40, 0..3),
        ) {
            let mut t = Tracker::default();
            for o in 0..40 {
                t.seen(0, o);
            }
            let mut finished = BTreeSet::new();
            for o in &order {
                if !keep_open.contains(o) {
                    t.finish(0, *o);
                    finished.insert(*o);
                }
                let first_open = (0..40).find(|x| !finished.contains(x)).unwrap_or(40);
                prop_assert_eq!(t.committable()[&0], first_open);
            }
            prop_assert_eq!(t.committable()[&0], keep_open.first().copied().unwrap_or(40));
        }
    }
}
