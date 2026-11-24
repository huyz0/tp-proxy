//! Singleflight (ADR 0006): one resolve per key, however many misses wait.
//!
//! The key is the namespace plus the values of every name in every
//! `key_headers` set seen so far (the union), since a miss does not yet know
//! which set its answer will name. Before the first answer the union is empty
//! and the key is the namespace alone, which is what collapses a cold storm.
//!
//! The leader holds a [`Leader`] guard. Finishing or dropping it removes the
//! flight and wakes every follower, so a leader whose future is dropped
//! mid-resolve hands over rather than stranding anyone. Followers do not take
//! the leader's answer, which was for the leader's headers: they re-read the
//! cache, and claim the key again if it still misses. The one outcome they
//! share is a transport failure, which says nothing about the request.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::watch;
use tpx_core::{
    Fingerprint, LogicalNamespace, ResolveError, ResolveRequest, Resolver, Unavailable,
};

use crate::cache::{Cache, CachedGrant, Lookup};
use crate::fingerprint::fingerprint;
use crate::stats::bump;

/// What a finished flight tells its followers.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Flight {
    /// Still running.
    Pending,
    /// Re-read the cache.
    Done,
    /// The resolver could not be reached; return this.
    Failed(ResolveError),
}

/// Flights in progress, by key.
pub(crate) type Flights = Mutex<HashMap<Fingerprint, watch::Receiver<Flight>>>;

/// Held by the one caller resolving a key.
struct Leader<'a> {
    flights: &'a Flights,
    key: Fingerprint,
    tx: Option<watch::Sender<Flight>>,
}

impl Leader<'_> {
    fn finish(mut self, flight: Flight) {
        if let Some(tx) = self.tx.take() {
            remove(self.flights, &self.key);
            let _ = tx.send(flight);
        }
    }
}

impl Drop for Leader<'_> {
    // Cancellation: the flight goes and the sender drops unsent, so every
    // follower wakes, re-reads, and one claims the key.
    fn drop(&mut self) {
        if self.tx.take().is_some() {
            remove(self.flights, &self.key);
        }
    }
}

fn remove(flights: &Flights, key: &Fingerprint) {
    flights
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(key);
}

enum Claim<'a> {
    Leader(Leader<'a>),
    Follower(watch::Receiver<Flight>),
}

fn claim(flights: &Flights, key: Fingerprint) -> Claim<'_> {
    let mut map = flights.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(rx) = map.get(&key) {
        return Claim::Follower(rx.clone());
    }
    let (tx, rx) = watch::channel(Flight::Pending);
    map.insert(key, rx);
    Claim::Leader(Leader {
        flights,
        key,
        tx: Some(tx),
    })
}

/// Whether followers may return the leader's error as their own.
const fn shared(e: ResolveError) -> bool {
    matches!(
        e,
        ResolveError::Unavailable(Unavailable::DeadlineExceeded | Unavailable::NotConnected)
    )
}

impl Cache {
    /// Resolve a request that missed, joining any resolve already running for
    /// the same key, and cache the answer. The future is `Send`; P07 runs it
    /// on the module's runtime.
    ///
    /// # Errors
    ///
    /// The resolver's error: refusals and unavailability as it reported
    /// them, or the leader's transport failure for a follower.
    pub async fn resolve<R: Resolver>(
        &self,
        resolver: &R,
        req: ResolveRequest,
    ) -> Result<Arc<CachedGrant>, ResolveError> {
        loop {
            let ns = req
                .logical_namespace
                .as_ref()
                .map(LogicalNamespace::borrowed);
            let key = fingerprint(ns, self.key_sets().union(), &req.headers);
            match claim(&self.inner.flights, key) {
                Claim::Leader(leader) => {
                    // Recheck: a flight that finished between our miss and
                    // our claim may have stored the answer.
                    if let Some(found) = self.reread(&req) {
                        leader.finish(Flight::Done);
                        return found;
                    }
                    let outcome = resolver.resolve(req.clone()).await;
                    let (result, flight) = self.settle(req, outcome, key);
                    leader.finish(flight);
                    return result;
                }
                Claim::Follower(mut rx) => {
                    bump(&self.inner.counters.joins, 1);
                    // An error means the leader was dropped; re-read either way.
                    if rx.changed().await.is_ok()
                        && let Flight::Failed(e) = *rx.borrow()
                    {
                        return Err(e);
                    }
                    if let Some(found) = self.reread(&req) {
                        return found;
                    }
                }
            }
        }
    }

    /// The cache's answer for `req`, if it has one.
    fn reread(&self, req: &ResolveRequest) -> Option<Result<Arc<CachedGrant>, ResolveError>> {
        let ns = req
            .logical_namespace
            .as_ref()
            .map(LogicalNamespace::borrowed);
        match self.find(ns, &req.headers) {
            Lookup::Fresh(g) | Lookup::Stale { grant: g, .. } => Some(Ok(g)),
            Lookup::Refused(r) => Some(Err(ResolveError::Refused(r))),
            Lookup::Miss => None,
        }
    }

    /// Cache an outcome and say what followers should do.
    fn settle(
        &self,
        req: ResolveRequest,
        outcome: Result<tpx_core::Resolved, ResolveError>,
        key: Fingerprint,
    ) -> (Result<Arc<CachedGrant>, ResolveError>, Flight) {
        match outcome {
            Ok(resolved) => {
                let g = self.insert(&req.headers, req.logical_namespace, resolved);
                (Ok(g), Flight::Done)
            }
            Err(e) if shared(e) => (Err(e), Flight::Failed(e)),
            // `key` is the union key; with no set known it is the namespace
            // alone and must not hold a refusal for everyone.
            Err(ResolveError::Refused(r)) if !self.key_sets().union().is_empty() => {
                self.refuse(key, r);
                (Err(ResolveError::Refused(r)), Flight::Done)
            }
            Err(e) => (Err(e), Flight::Done),
        }
    }
}

#[cfg(test)]
#[path = "flight_tests.rs"]
mod tests;
