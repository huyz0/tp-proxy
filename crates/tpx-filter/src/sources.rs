//! Mapping copy and branch sources through the tenant's grants (ADR 0009).
//!
//! A source is looked up in the cache with the request's own headers,
//! exactly as if the client had addressed that namespace. A grant for the
//! same tenant gives its physical namespace; anything else refuses the
//! write. A miss makes the scan wait ([`SourceMap::pending`]) while the
//! filter resolves the source off the worker.

use std::cell::RefCell;
use tpx_cache::{Cache, CachedGrant, Lookup};

use tpx_core::{
    ErrorCode, LogicalNamespace, LogicalNamespaceRef, PhysicalNamespace, ResolveError, Route,
    TenantId,
};
use tpx_json::SourceMap;

use crate::RequestHeaders;
use crate::pool::{KEEP, Pool};

thread_local! {
    static FREE_TENANTS: RefCell<Vec<Vec<u8>>> = const { RefCell::new(Vec::new()) };
}
/// Tenant copies, reused per worker (see [`crate::pool`]). A tenant id is
/// at most 256 bytes, so a thread keeps 16 KiB of them at most.
static TENANTS: Pool<Vec<u8>> = Pool::bounded(&FREE_TENANTS, KEEP, 256);

/// The source map for one scanned request.
pub(crate) struct Sources {
    cache: Cache,
    pub(crate) headers: RequestHeaders,
    /// The tenant's id, copied into a reused buffer.
    tenant: Vec<u8>,
    pub(crate) route: Route,
    /// The grant's `allow_copy_and_branch`.
    allowed: bool,
    /// The answer for the source the scan waits on, once resolved.
    answer: Option<(LogicalNamespace, Result<PhysicalNamespace, ErrorCode>)>,
    /// The source the scan waits on: a cache miss.
    pub(crate) wanted: Option<LogicalNamespace>,
    /// Why the last source was refused, when it was not simply outside the
    /// tenant.
    pub(crate) refusal: Option<ErrorCode>,
}

impl Sources {
    pub(crate) fn new(
        cache: Cache,
        headers: RequestHeaders,
        tenant: &TenantId,
        route: Route,
        allowed: bool,
    ) -> Self {
        let mut copy = TENANTS.take(tenant.as_str().len());
        copy.extend_from_slice(tenant.as_str().as_bytes());
        Self {
            cache,
            headers,
            tenant: copy,
            route,
            allowed,
            answer: None,
            wanted: None,
            refusal: None,
        }
    }

    /// The physical namespace `grant` gives a source, if it is this
    /// tenant's.
    fn accept(&self, grant: &CachedGrant) -> Result<PhysicalNamespace, ErrorCode> {
        if grant.tenant().as_str().as_bytes() != self.tenant.as_slice() {
            return Err(ErrorCode::SourceNotPermitted);
        }
        grant
            .grant()
            .physical_for(self.route)
            .cloned()
            .map_err(|_| ErrorCode::InvalidGrant)
    }

    /// Record the resolve of the source the scan waits on.
    pub(crate) fn answer(
        &mut self,
        logical: LogicalNamespace,
        answer: Option<Result<std::sync::Arc<CachedGrant>, ResolveError>>,
    ) {
        let result = match answer {
            Some(Ok(g)) => self.accept(&g),
            // A name the resolver refuses is not one of the tenant's.
            Some(Err(ResolveError::Refused(_))) => Err(ErrorCode::SourceNotPermitted),
            Some(Err(e)) => Err(e.code()),
            None => Err(ErrorCode::ResolverUnavailable),
        };
        self.answer = Some((logical, result));
    }

    fn refuse(&mut self, code: ErrorCode) -> Option<PhysicalNamespace> {
        self.refusal = (code != ErrorCode::SourceNotPermitted).then_some(code);
        None
    }
}

impl Drop for Sources {
    fn drop(&mut self) {
        TENANTS.give(std::mem::take(&mut self.tenant));
    }
}

impl SourceMap for Sources {
    fn physical(&mut self, _: &str, logical: LogicalNamespaceRef<'_>) -> Option<PhysicalNamespace> {
        self.wanted = None;
        self.refusal = None;
        if !self.allowed {
            return self.refuse(ErrorCode::OperationNotPermitted);
        }
        if let Some((name, result)) = self.answer.take()
            && name.as_str() == logical.as_str()
        {
            return result.map_or_else(|code| self.refuse(code), Some);
        }
        let found = match self.cache.lookup(self.route, Some(logical), &self.headers) {
            // A stale source serves; its refresh is left to the next
            // request that addresses it.
            Lookup::Fresh(g) | Lookup::Stale { grant: g, .. } => self.accept(&g),
            Lookup::Refused(_) => Err(ErrorCode::SourceNotPermitted),
            Lookup::Miss => {
                self.wanted = Some(logical.to_owned());
                return None;
            }
        };
        found.map_or_else(|code| self.refuse(code), Some)
    }

    fn pending(&self) -> bool {
        self.wanted.is_some()
    }
}
