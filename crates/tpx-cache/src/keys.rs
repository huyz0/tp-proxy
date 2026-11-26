//! The keys and entries the cache's maps hold.

use std::hash::{Hash, Hasher};
use std::sync::Arc;

use tpx_core::{Fingerprint, Grant, LogicalNamespace, LogicalNamespaceRef, TenantId, Timestamp};

use crate::shard::Prehashed;

/// A grant as the cache holds it, with the tenant and namespace it is for.
#[derive(Debug)]
pub struct CachedGrant {
    pub(crate) tenant: TenantId,
    pub(crate) logical_namespace: Option<LogicalNamespace>,
    pub(crate) grant: Grant,
}

impl CachedGrant {
    /// The tenant.
    #[must_use]
    pub fn tenant(&self) -> &TenantId {
        &self.tenant
    }

    /// The logical namespace; `None` for a `List` grant.
    #[must_use]
    pub fn logical_namespace(&self) -> Option<&LogicalNamespace> {
        self.logical_namespace.as_ref()
    }

    /// The grant.
    #[must_use]
    pub fn grant(&self) -> &Grant {
        &self.grant
    }

    /// Whether this grant was answered for `namespace`: a guard against a
    /// fingerprint collision serving another namespace's grant.
    pub(crate) fn is_for(&self, namespace: Option<LogicalNamespaceRef<'_>>) -> bool {
        self.logical_namespace
            .as_ref()
            .map(LogicalNamespace::borrowed)
            == namespace
    }
}

/// A fingerprint as a map key. Its map hash is its first eight bytes mixed
/// with the cache's random key, so a client cannot grind header values that
/// pile into one shard or probe group (the digest itself is unkeyed).
#[derive(Debug, Clone, Copy)]
pub(crate) struct FpKey {
    pub(crate) fp: Fingerprint,
    pub(crate) hash: u64,
}

impl PartialEq for FpKey {
    fn eq(&self, other: &Self) -> bool {
        self.fp == other.fp
    }
}

impl Eq for FpKey {}

impl Hash for FpKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write_u64(self.hash);
    }
}

impl Prehashed for FpKey {
    fn prehash(&self) -> u64 {
        self.hash
    }
}

/// One request's answer: the grant the resolver gave for exactly these key
/// header values, namespace and route class (ADR 0033), and its refresh
/// state. Every caller holds its own grant: two callers of one tenant are
/// two entries, so one can never be served the other's credential or
/// permissions.
#[derive(Debug)]
pub(crate) struct FpEntry {
    pub(crate) cached: Arc<CachedGrant>,
    /// The fingerprint's own fresh time, from `fingerprint_ttl`.
    pub(crate) fresh_until: Timestamp,
    /// The grant's fresh time, from its `ttl`.
    pub(crate) grant_fresh_until: Timestamp,
    /// A [`Refresh`] ticket is out for this entry.
    ///
    /// [`Refresh`]: crate::Refresh
    pub(crate) refreshing: bool,
    /// Tells this entry from a later one under the same fingerprint.
    pub(crate) generation: u64,
}
