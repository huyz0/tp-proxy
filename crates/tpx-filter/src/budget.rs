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
//! In Envoy, one budget per worker thread, with no lock or atomic, as the
//! filter's pools are: a stream lives on one worker. The ext_proc service
//! moves a stream's task between threads, so its brain keeps one budget
//! for the process behind a lock instead ([`Home::Shared`], P17).

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};

use tpx_cache::Cache;
use tpx_core::{Clock, Resolver};

use crate::actions::{Resume, Spawn};
use crate::{Brain, Settings};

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
#[cfg(test)]
pub(crate) fn with<T>(f: impl FnOnce(&mut Budget) -> T) -> T {
    Home::Worker.with(f)
}

/// Where a brain's budget lives.
#[derive(Clone, Default)]
pub(crate) enum Home {
    /// One per worker thread: Envoy runs a stream on one worker.
    #[default]
    Worker,
    /// One for the process: the host moves a stream between threads.
    Shared(Arc<Mutex<Budget>>),
}

impl Home {
    /// Run `f` on the budget.
    pub(crate) fn with<T>(&self, f: impl FnOnce(&mut Budget) -> T) -> T {
        match self {
            Self::Worker => BUDGET.with(|b| f(&mut b.borrow_mut())),
            // The budget holds no invariant a panic midway could break
            // that a later release would not repair.
            Self::Shared(b) => f(&mut b.lock().unwrap_or_else(PoisonError::into_inner)),
        }
    }

    /// Release `place` and wake who it lets in, once the budget is no
    /// longer borrowed.
    pub(crate) fn release(&self, limit: u64, place: Place) {
        for r in self.with(|b| b.release(limit, place)) {
            r.resume();
        }
    }
}

impl<R: Resolver + 'static> Brain<R> {
    /// As [`Brain::new`], for a host that moves a stream between threads
    /// (the ext_proc service's runtime): the capture budget is one for the
    /// process, behind a lock, so a stream releases what it was charged
    /// wherever it ends (ADR 0037).
    pub fn new_shared_budget(
        cache: Cache,
        resolver: Arc<R>,
        spawner: Arc<dyn Spawn>,
        clock: Arc<dyn Clock>,
        settings: Settings,
    ) -> Arc<Self> {
        let home = Home::Shared(Arc::default());
        Self::build(cache, resolver, spawner, clock, settings, home)
    }
}

#[cfg(test)]
#[path = "budget_tests.rs"]
mod tests;
