//! The negative cache and push invalidation (ADR 0006).

use tpx_core::{Fingerprint, LogicalNamespace, Refusal, TenantId};

use crate::cache::{Cache, FpKey, GrantKey, NEGATIVE_TTL};
use crate::shard::Prehashed;

impl Cache {
    /// Remember a refusal for [`NEGATIVE_TTL`], under the union key `fp`.
    pub(crate) fn refuse(&self, fp: Fingerprint, refusal: Refusal) {
        let now = self.inner.clock.now();
        let fp = FpKey(fp);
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
