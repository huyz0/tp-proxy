//! The negative cache and push invalidation (ADR 0006).

use std::sync::atomic::Ordering;

use tpx_core::{Header, LogicalNamespace, LogicalNamespaceRef, Refusal, Route, TenantId};

use crate::cache::{Cache, NEGATIVE_TTL};
use crate::fingerprint::{HeaderSource, refusal_fingerprint};
use crate::shard::Prehashed;

impl Cache {
    /// Remember a refusal of `headers` on `route` for [`NEGATIVE_TTL`], under
    /// the union key and that route alone (ADR 0034), if it is safe to: only when some set is known and the request
    /// carries every name in the union. A request missing one of them may be
    /// using a scheme whose set the cache has not seen, and its refusal
    /// would then hold for every other client of that scheme (the spec
    /// says more).
    pub(crate) fn refuse(
        &self,
        route: Route,
        namespace: Option<LogicalNamespaceRef<'_>>,
        headers: &[Header],
        refusal: Refusal,
    ) {
        let fp = self.with_key_sets(|sets| {
            let union = sets.union();
            let present = |name: &str| {
                let mut any = false;
                headers.each_value(name, &mut |_| any = true);
                any
            };
            (!union.is_empty() && union.iter().all(|n| present(n)))
                .then(|| self.fp_key(refusal_fingerprint(route, namespace, union, headers)))
        });
        let Some(fp) = fp else { return };
        let now = self.inner.clock.now();
        let evicted = self.inner.negatives.shard(fp.prehash()).insert(
            fp,
            refusal,
            now.saturating_add(NEGATIVE_TTL),
            now,
        );
        self.count_evictions(evicted);
    }

    /// Drop cached grants for push invalidation (`WatchInvalidations`): one
    /// namespace's, or with `None` every grant the tenant holds, its `List`
    /// grant included. Every caller's grant for it goes, so each misses and
    /// asks again. Returns how many grants were dropped.
    #[must_use]
    pub fn invalidate(&self, tenant: &TenantId, namespace: Option<&LogicalNamespace>) -> usize {
        // First, so a resolve in flight cannot store an answer from before.
        self.inner.epoch.fetch_add(1, Ordering::SeqCst);
        let mut dropped = 0;
        self.inner.fingerprints.each(|shard| {
            shard.retain(|_, e| {
                let g = &e.cached;
                let hit = g.tenant == *tenant
                    && namespace.is_none_or(|ns| g.logical_namespace.as_ref() == Some(ns));
                dropped += usize::from(hit);
                !hit
            });
        });
        dropped
    }
}

#[cfg(test)]
#[path = "negative_tests.rs"]
mod tests;
