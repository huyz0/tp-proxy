//! One write in flight per namespace, many namespaces at once. Records of
//! one namespace wait in its lane in arrival order and start only when the
//! one before them has finished, so a retried record holds back the ones
//! after it (P10-AC5). Pure: the runner drives it.

use std::collections::{BTreeMap, VecDeque};

/// Lanes of jobs keyed by namespace.
#[derive(Debug)]
pub struct Lanes<J> {
    by_name: BTreeMap<String, Lane<J>>,
    /// Lanes with work and nothing in flight, in the order they became so.
    ready: VecDeque<String>,
    in_flight: usize,
    queued: usize,
    max: usize,
}

#[derive(Debug)]
struct Lane<J> {
    queue: VecDeque<J>,
    busy: bool,
}

impl<J> Lanes<J> {
    /// Lanes with at most `max` jobs in flight across them (at least 1).
    #[must_use]
    pub fn new(max: usize) -> Self {
        Self {
            by_name: BTreeMap::new(),
            ready: VecDeque::new(),
            in_flight: 0,
            queued: 0,
            max: max.max(1),
        }
    }

    /// Queue `job` behind every earlier job of `lane`.
    pub fn push(&mut self, lane: &str, job: J) {
        let l = self.by_name.entry(lane.to_owned()).or_insert_with(|| Lane {
            queue: VecDeque::new(),
            busy: false,
        });
        if !l.busy && l.queue.is_empty() {
            self.ready.push_back(lane.to_owned());
        }
        l.queue.push_back(job);
        self.queued += 1;
    }

    /// The next job to start, if a lane is free and the cap allows. The
    /// caller must call [`Lanes::done`] with its lane when it finishes.
    pub fn start(&mut self) -> Option<(String, J)> {
        if self.in_flight >= self.max {
            return None;
        }
        let lane = self.ready.pop_front()?;
        let l = self.by_name.get_mut(&lane)?;
        let job = l.queue.pop_front()?;
        l.busy = true;
        self.in_flight += 1;
        self.queued -= 1;
        Some((lane, job))
    }

    /// The job in flight on `lane` has finished.
    pub fn done(&mut self, lane: &str) {
        let Some(l) = self.by_name.get_mut(lane) else {
            return;
        };
        if !l.busy {
            return;
        }
        l.busy = false;
        self.in_flight -= 1;
        if l.queue.is_empty() {
            self.by_name.remove(lane);
        } else {
            self.ready.push_back(lane.to_owned());
        }
    }

    /// Jobs in flight.
    #[must_use]
    pub const fn in_flight(&self) -> usize {
        self.in_flight
    }

    /// Jobs waiting to start.
    #[must_use]
    pub const fn queued(&self) -> usize {
        self.queued
    }

    /// Drop every job not yet started, returning them; jobs in flight are
    /// left to finish.
    pub fn drain_queued(&mut self) -> Vec<J> {
        self.retain_queued(|_| false)
    }

    /// Drop the jobs not yet started for which `keep` is false, returning
    /// them; the rest keep their places, and jobs in flight finish.
    pub fn retain_queued(&mut self, mut keep: impl FnMut(&J) -> bool) -> Vec<J> {
        let mut out = Vec::new();
        for l in self.by_name.values_mut() {
            let mut kept = VecDeque::with_capacity(l.queue.len());
            for j in l.queue.drain(..) {
                if keep(&j) {
                    kept.push_back(j);
                } else {
                    out.push(j);
                }
            }
            l.queue = kept;
        }
        self.by_name.retain(|_, l| l.busy || !l.queue.is_empty());
        let by_name = &self.by_name;
        self.ready
            .retain(|n| by_name.get(n).is_some_and(|l| !l.queue.is_empty()));
        self.queued -= out.len();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_job_per_lane_and_at_most_max_in_flight() {
        let mut l = Lanes::new(2);
        for (lane, j) in [("a", 1), ("a", 2), ("b", 3), ("c", 4)] {
            l.push(lane, j);
        }
        assert_eq!(l.queued(), 4);
        assert_eq!(l.start(), Some(("a".into(), 1)));
        assert_eq!(l.start(), Some(("b".into(), 3)));
        assert_eq!(l.start(), None, "the cap");
        assert_eq!(l.in_flight(), 2);
        l.done("a");
        assert_eq!(l.start(), Some(("c".into(), 4)), "a's next waits its turn");
        l.done("b");
        assert_eq!(l.start(), Some(("a".into(), 2)));
        assert_eq!(l.start(), None);
        l.done("c");
        l.done("a");
        l.done("a");
        l.done("zz");
        assert_eq!((l.in_flight(), l.queued()), (0, 0));
        assert_eq!(l.start(), None);
    }

    #[test]
    fn a_busy_lane_holds_its_later_jobs_back() {
        let mut l = Lanes::new(8);
        l.push("a", 1);
        assert_eq!(l.start(), Some(("a".into(), 1)));
        l.push("a", 2);
        assert_eq!(l.start(), None, "1 is still in flight");
        l.done("a");
        assert_eq!(l.start(), Some(("a".into(), 2)));
    }

    #[test]
    fn draining_keeps_what_is_in_flight() {
        let mut l = Lanes::new(1);
        for (lane, j) in [("a", 1), ("a", 2), ("b", 3)] {
            l.push(lane, j);
        }
        assert_eq!(l.start(), Some(("a".into(), 1)));
        let mut dropped = l.drain_queued();
        dropped.sort_unstable();
        assert_eq!(dropped, [2, 3]);
        assert_eq!((l.in_flight(), l.queued()), (1, 0));
        l.done("a");
        assert_eq!(l.start(), None);
    }

    #[test]
    fn retaining_keeps_the_chosen_jobs_in_their_places() {
        let mut l = Lanes::new(1);
        for (lane, j) in [("a", 1), ("a", 2), ("a", 5), ("b", 6), ("c", 3)] {
            l.push(lane, j);
        }
        assert_eq!(l.start(), Some(("a".into(), 1)));
        let mut dropped = l.retain_queued(|j| *j < 4);
        dropped.sort_unstable();
        assert_eq!(dropped, [5, 6]);
        assert_eq!(l.queued(), 2);
        assert_eq!(l.start(), None, "the cap");
        l.done("a");
        assert_eq!(l.start(), Some(("c".into(), 3)), "b left the ready list");
        l.done("c");
        assert_eq!(l.start(), Some(("a".into(), 2)));
        l.done("a");
        assert_eq!((l.start(), l.queued(), l.in_flight()), (None, 0, 0));
    }

    #[test]
    fn a_zero_cap_is_one() {
        let mut l = Lanes::new(0);
        l.push("a", ());
        assert!(l.start().is_some());
    }
}
