//! Stale-while-revalidate (ADR 0006). A grant past its fresh time and before
//! its stale end is served at once (a fingerprint only during an outage), and the first lookup to
//! see it stale gets a [`Refresh`] ticket: the one background refresh for
//! that fingerprint. The ticket clears the refreshing mark when dropped,
//! finished or not, so a refresh that is cancelled or never spawned lets the
//! next lookup try.

use std::fmt;

use tpx_core::{LogicalNamespace, ResolveError, ResolveRequest, Resolver};

use crate::cache::{Cache, FpKey};
use crate::shard::Prehashed;
use crate::stats::bump;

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
            .field("fingerprint", &self.fp.fp)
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
        let epoch = self.epoch();
        match resolver.resolve(req.clone()).await {
            Ok(answer) => {
                self.set_resolver_down(false);
                self.insert_since(
                    epoch,
                    req.route,
                    &req.headers,
                    req.logical_namespace,
                    answer,
                );
            }
            // The resolver now refuses this request: stop mapping it. Its
            // grant was its own (ADR 0034); other callers of the tenant hold
            // theirs and refresh on their own.
            Err(ResolveError::Refused(r)) => {
                let ns = req
                    .logical_namespace
                    .as_ref()
                    .map(LogicalNamespace::borrowed);
                self.set_resolver_down(false);
                self.refuse(req.route, ns, &req.headers, r);
                let mut shard = self.inner.fingerprints.shard(ticket.fp.prehash());
                if shard
                    .peek_mut(&ticket.fp)
                    .is_some_and(|s| s.value.generation == ticket.generation)
                {
                    shard.remove(&ticket.fp);
                }
            }
            Err(ResolveError::Unavailable(_)) => {
                self.set_resolver_down(true);
                bump(&self.inner.counters.refresh_errors, 1);
            }
            Err(ResolveError::InvalidGrant(_)) => {
                bump(&self.inner.counters.refresh_errors, 1);
            }
        }
        drop(ticket);
    }
}

#[cfg(test)]
#[path = "refresh_tests.rs"]
mod tests;
