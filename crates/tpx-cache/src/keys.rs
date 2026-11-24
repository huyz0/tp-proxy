//! The keys and entries the cache's maps hold.

use std::hash::{BuildHasher, Hash, Hasher, RandomState};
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
}

/// `(tenant, logical namespace)`, hashed once when made.
#[derive(Debug)]
pub(crate) struct GrantKey {
    pub(crate) tenant: TenantId,
    pub(crate) namespace: Option<LogicalNamespace>,
    pub(crate) hash: u64,
}

impl GrantKey {
    pub(crate) fn new(
        hasher: &RandomState,
        tenant: TenantId,
        namespace: Option<LogicalNamespace>,
    ) -> Self {
        let hash = hasher.hash_one((
            tenant.as_str(),
            namespace.as_ref().map(LogicalNamespace::as_str),
        ));
        Self {
            tenant,
            namespace,
            hash,
        }
    }

    pub(crate) fn is_for(&self, namespace: Option<LogicalNamespaceRef<'_>>) -> bool {
        self.namespace.as_ref().map(LogicalNamespace::borrowed) == namespace
    }
}

impl PartialEq for GrantKey {
    fn eq(&self, other: &Self) -> bool {
        self.hash == other.hash && self.tenant == other.tenant && self.namespace == other.namespace
    }
}

impl Eq for GrantKey {}

impl Hash for GrantKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        state.write_u64(self.hash);
    }
}

impl Prehashed for Arc<GrantKey> {
    fn prehash(&self) -> u64 {
        self.hash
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

#[derive(Debug)]
pub(crate) struct GrantEntry {
    pub(crate) cached: Arc<CachedGrant>,
    pub(crate) fresh_until: Timestamp,
}

/// Where a fingerprint points, and its refresh state. A refresh
/// revalidates one request's mapping and its grant together, so the ticket
/// belongs to the fingerprint.
#[derive(Debug)]
pub(crate) struct FpEntry {
    pub(crate) key: Arc<GrantKey>,
    pub(crate) fresh_until: Timestamp,
    /// A [`Refresh`] ticket is out for this entry.
    pub(crate) refreshing: bool,
    /// Tells this entry from a later one under the same fingerprint.
    pub(crate) generation: u64,
}
