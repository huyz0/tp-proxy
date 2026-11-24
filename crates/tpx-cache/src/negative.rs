//! The negative cache and push invalidation (ADR 0006).

use std::sync::atomic::Ordering;

use tpx_core::{Header, LogicalNamespace, LogicalNamespaceRef, Refusal, TenantId};

use crate::cache::{Cache, GrantKey, NEGATIVE_TTL};
use crate::fingerprint::{HeaderSource, fingerprint};
use crate::shard::Prehashed;

impl Cache {
    /// Remember a refusal of `headers` for [`NEGATIVE_TTL`], under the union
    /// key, if it is safe to: only when some set is known and the request
    /// carries every name in the union. A request missing one of them may be
    /// using a scheme whose set the cache has not seen, and its refusal
    /// would then hold for every other client of that scheme (the spec
    /// says more).
    pub(crate) fn refuse(
        &self,
        namespace: Option<LogicalNamespaceRef<'_>>,
        headers: &[Header],
        refusal: Refusal,
    ) {
        let fp = {
            let sets = self.key_sets();
            let union = sets.union();
            let present = |name: &str| {
                let mut any = false;
                headers.each_value(name, &mut |_| any = true);
                any
            };
            if union.is_empty() || !union.iter().all(|n| present(n)) {
                return;
            }
            self.fp_key(fingerprint(namespace, union, headers))
        };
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
    /// grant included. Fingerprints pointing at a dropped grant then miss.
    /// Returns how many grants were dropped.
    #[must_use]
    pub fn invalidate(&self, tenant: &TenantId, namespace: Option<&LogicalNamespace>) -> usize {
        // First, so a resolve in flight cannot store an answer from before.
        self.inner.epoch.fetch_add(1, Ordering::SeqCst);
        if let Some(ns) = namespace {
            let key = GrantKey::new(&self.inner.hasher, tenant.clone(), Some(ns.clone()));
            return usize::from(self.inner.grants.shard(key.hash).remove(&key).is_some());
        }
        let mut dropped = 0;
        self.inner.grants.each(|shard| {
            shard.retain(|k, _| {
                let keep = k.tenant != *tenant;
                dropped += usize::from(!keep);
                keep
            });
        });
        dropped
    }
}

#[cfg(test)]
#[path = "negative_tests.rs"]
mod tests;
