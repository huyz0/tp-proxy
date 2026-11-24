//! [`FakeResolver`]: an in-memory [`Resolver`] for tier 1 tests.
//!
//! It answers from the same prefix table as the mock binary
//! ([`prefix_plan`]), so `slow-200-acme` really takes 200 ms of Tokio time:
//! with `tokio::time::pause` that costs nothing and stays deterministic. It
//! counts every call, and can be taken down and brought back to test
//! serve-stale and recovery.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use tpx_core::{ResolveError, ResolveRequest, Resolved, Resolver, Unavailable};

use crate::resolver::prefix_plan;

/// See the module docs.
#[derive(Debug, Default)]
pub struct FakeResolver {
    calls: AtomicU64,
    down: AtomicBool,
}

impl FakeResolver {
    /// An up resolver with no calls yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Calls since creation or the last [`FakeResolver::reset`], including
    /// refused and failed ones.
    #[must_use]
    pub fn calls(&self) -> u64 {
        self.calls.load(Ordering::SeqCst)
    }

    /// Set the call count back to zero.
    pub fn reset(&self) {
        self.calls.store(0, Ordering::SeqCst);
    }

    /// While down, every call fails as `Unavailable(NotConnected)` at once,
    /// as the real client does when the socket is gone.
    pub fn set_down(&self, down: bool) {
        self.down.store(down, Ordering::SeqCst);
    }
}

impl Resolver for FakeResolver {
    async fn resolve(&self, req: ResolveRequest) -> Result<Resolved, ResolveError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        if self.down.load(Ordering::SeqCst) {
            return Err(ResolveError::Unavailable(Unavailable::NotConnected));
        }
        let plan = prefix_plan(&req);
        if !plan.delay.is_zero() {
            tokio::time::sleep(plan.delay).await;
        }
        plan.outcome
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use tpx_core::{Header, LogicalNamespace, Refusal, Route, SecretBytes};

    use super::*;

    fn req(tenant: &str) -> ResolveRequest {
        ResolveRequest {
            headers: vec![Header {
                name: "x-tenant".into(),
                value: SecretBytes::from(tenant.as_bytes()),
            }],
            logical_namespace: Some(LogicalNamespace::parse("orders").unwrap()),
            route: Route::Write,
            request_id: None,
        }
    }

    #[tokio::test]
    async fn answers_from_the_prefix_table_and_counts() {
        let f = FakeResolver::new();
        let ok = f.resolve(req("nokms-acme")).await.unwrap();
        assert!(ok.grant.kms.is_none());
        assert_eq!(
            ok.grant.physical_for(Route::Write).unwrap().as_str(),
            "t_nokms-acme__orders"
        );
        assert_eq!(
            f.resolve(req("refuse-x")).await.unwrap_err(),
            ResolveError::Refused(Refusal::PermissionDenied)
        );
        assert_eq!(f.calls(), 2);
        f.reset();
        assert_eq!(f.calls(), 0);
    }

    #[tokio::test]
    async fn down_fails_fast_and_up_recovers() {
        let f = FakeResolver::new();
        f.set_down(true);
        assert_eq!(
            f.resolve(req("acme")).await.unwrap_err(),
            ResolveError::Unavailable(Unavailable::NotConnected)
        );
        f.set_down(false);
        assert!(f.resolve(req("acme")).await.is_ok());
        assert_eq!(f.calls(), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn slow_tenants_take_their_time_concurrently() {
        let f = Arc::new(FakeResolver::new());
        let calls: Vec<_> = (0..8)
            .map(|_| {
                let f = Arc::clone(&f);
                tokio::spawn(async move { f.resolve(req("slow-200-acme")).await })
            })
            .collect();
        tokio::time::sleep(Duration::from_millis(199)).await;
        assert_eq!(f.calls(), 8, "all eight are in flight together");
        assert!(calls.iter().all(|c| !c.is_finished()));
        for c in calls {
            assert!(c.await.unwrap().is_ok());
        }
    }
}
