//! The per-worker budget of captured body bytes not yet acknowledged
//! (ADR 0031).
//!
//! A captured request is charged, when admitted, what the bridge and the
//! side stream may hold of it at once: its `content-length`, but never more
//! than `stream_window_bytes`, since the filter holds the client's body
//! while more than that is unread (P16, H5 of the review). A large or slow
//! write therefore takes one window of the budget, not its whole length,
//! and smaller writes on its worker still get in beside it. A request is
//! admitted when nobody waits ahead of it and its charge fits, or when
//! nothing else is in flight. Its charge is released when its capture
//! stream ends, and the waiters that then fit are admitted in arrival
//! order and woken.
//!
//! One budget per worker thread, with no lock or atomic, as the filter's
//! pools are: a stream lives on one worker.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};

use crate::actions::Resume;

/// A request's place in the budget.
pub(crate) type Place = u64;

struct Waiter {
    place: Place,
    charge: u64,
    resume: Box<dyn Resume>,
}

/// The bytes charged on one worker, and who waits for room.
#[derive(Default)]
pub(crate) struct Budget {
    used: u64,
    next: Place,
    admitted: HashMap<Place, u64>,
    queue: VecDeque<Waiter>,
}

/// What [`Budget::admit`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Admit {
    /// Admitted: go on.
    Now(Place),
    /// Waiting: the resume fires once admitted.
    Queued(Place),
}

impl Budget {
    fn fits(&self, limit: u64, charge: u64) -> bool {
        self.admitted.is_empty() || self.used.saturating_add(charge) <= limit
    }

    /// Admit a request charged `charge`, or queue it behind the others.
    pub(crate) fn admit(&mut self, limit: u64, charge: u64, resume: Box<dyn Resume>) -> Admit {
        let place = self.next;
        self.next += 1;
        if self.queue.is_empty() && self.fits(limit, charge) {
            self.used += charge;
            self.admitted.insert(place, charge);
            return Admit::Now(place);
        }
        self.queue.push_back(Waiter {
            place,
            charge,
            resume,
        });
        Admit::Queued(place)
    }

    /// Whether `place` has been admitted.
    pub(crate) fn is_admitted(&self, place: Place) -> bool {
        self.admitted.contains_key(&place)
    }

    /// Release `place`, admitted or waiting, and return the resumes of the
    /// waiters that now fit, to be fired once the budget is no longer
    /// borrowed.
    #[must_use]
    pub(crate) fn release(&mut self, limit: u64, place: Place) -> Vec<Box<dyn Resume>> {
        if let Some(c) = self.admitted.remove(&place) {
            self.used -= c;
        } else {
            self.queue.retain(|w| w.place != place);
        }
        let mut woken = Vec::new();
        while let Some(w) = self.queue.front()
            && self.fits(limit, w.charge)
        {
            let Some(w) = self.queue.pop_front() else {
                break;
            };
            self.used += w.charge;
            self.admitted.insert(w.place, w.charge);
            woken.push(w.resume);
        }
        woken
    }

    /// The bytes charged now.
    #[cfg(test)]
    pub(crate) fn used(&self) -> u64 {
        self.used
    }

    /// Requests admitted and not released.
    #[cfg(test)]
    pub(crate) fn in_flight(&self) -> usize {
        self.admitted.len()
    }
}

thread_local! {
    static BUDGET: RefCell<Budget> = RefCell::new(Budget::default());
}

/// Run `f` on this worker's budget.
pub(crate) fn with<T>(f: impl FnOnce(&mut Budget) -> T) -> T {
    BUDGET.with(|b| f(&mut b.borrow_mut()))
}

/// Release `place` on this worker and wake who it lets in.
pub(crate) fn release(limit: u64, place: Place) {
    for r in with(|b| b.release(limit, place)) {
        r.resume();
    }
}

#[cfg(test)]
#[path = "budget_tests.rs"]
mod tests;
