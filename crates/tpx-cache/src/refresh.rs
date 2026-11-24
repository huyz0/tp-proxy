//! Stale-while-revalidate (ADR 0006). A grant or fingerprint past its fresh
//! time and before its stale end is served at once, and the first lookup to
//! see it stale gets a [`Refresh`] ticket: the one background refresh for
//! that fingerprint. The ticket clears the refreshing mark when dropped,
//! finished or not, so a refresh that is cancelled or never spawned lets the
//! next lookup try.

use std::fmt;
use std::sync::atomic::Ordering;

use tpx_core::{LogicalNamespace, ResolveError, ResolveRequest, Resolver};

use crate::cache::{Cache, FpKey};
use crate::fingerprint::fingerprint;
use crate::shard::Prehashed;

/// The right to refresh one stale grant. Send it with the request to
/// [`Cache::refresh`] on a runtime; dropping it gives the right back.
pub struct Refresh {
    pub(crate) cache: Cache,
    pub(crate) fp: FpKey,
    pub(crate) generation: u64,
}

impl fmt::Debug for Refresh {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Refresh")
            .field("fingerprint", &self.fp.0)
            .finish_non_exhaustive()
    }
}

impl Drop for Refresh {
    fn drop(&mut self) {
        let mut shard = self.cache.inner.fingerprints.shard(self.fp.prehash());
        // Only the entry this ticket was issued for: a newer one has its own.
        if let Some(slot) = shard.peek_mut(&self.fp)
            && slot.value.generation == self.generation
        {
            slot.value.refreshing = false;
        }
    }
}

impl Cache {
    /// Refresh a stale grant in the background. A new answer replaces it; an
    /// unreachable or broken resolver leaves the stale grant in place until
    /// `stale_until` and counts a refresh error.
    pub async fn refresh<R: Resolver>(&self, resolver: &R, req: ResolveRequest, ticket: Refresh) {
        match resolver.resolve(req.clone()).await {
            Ok(answer) => {
                self.insert(&req.headers, req.logical_namespace, answer);
            }
            // The resolver now refuses this request: stop mapping it. The
            // grant stays for the tenant's other requests, which refresh on
            // their own.
            Err(ResolveError::Refused(r)) => {
                let ns = req
                    .logical_namespace
                    .as_ref()
                    .map(LogicalNamespace::borrowed);
                let union = fingerprint(ns, self.key_sets().union(), &req.headers);
                self.refuse(union, r);
                let mut shard = self.inner.fingerprints.shard(ticket.fp.prehash());
                if shard
                    .peek_mut(&ticket.fp)
                    .is_some_and(|s| s.value.generation == ticket.generation)
                {
                    shard.remove(&ticket.fp);
                }
            }
            Err(ResolveError::Unavailable(_) | ResolveError::InvalidGrant(_)) => {
                self.inner.refresh_errors.fetch_add(1, Ordering::Relaxed);
            }
        }
        drop(ticket);
    }
}

#[cfg(test)]
#[path = "refresh_tests.rs"]
mod tests;
