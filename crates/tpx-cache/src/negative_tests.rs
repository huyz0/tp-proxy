//! The negative cache and push invalidation.

use std::time::Duration;

use std::sync::Arc;

use tpx_core::{
    Header, KeyHeaders, LogicalNamespace, Refusal, ResolveError, ResolveRequest, Resolved,
    Resolver, SecretBytes, TenantId, Unavailable,
};
use tpx_testkit::FakeResolver;

use crate::cache::tests::{answer, cache, hdrs, ns, put, req};
use crate::{Cache, Lookup, NEGATIVE_TTL};

async fn warm(c: &Cache, r: &FakeResolver) {
    // One answer teaches the cache the x-tenant set; refusals key on it.
    c.resolve(r, req("acme", Some("orders"))).await.unwrap();
}

/// P06-AC6: refusals are remembered for 5 s; unavailability never.
#[tokio::test]
async fn p06_ac6_a_refusal_is_remembered_for_five_seconds_and_unavailability_never() {
    let (c, clock) = cache(10_000);
    let r = FakeResolver::new();
    warm(&c, &r).await;
    let refused = ResolveError::Refused(Refusal::PermissionDenied);
    let q = req("refuse-x", Some("orders"));
    assert_eq!(c.resolve(&r, q.clone()).await.unwrap_err(), refused);
    assert_eq!(r.calls(), 2);
    clock.advance(NEGATIVE_TTL.saturating_sub(Duration::from_nanos(1)));
    assert!(matches!(
        c.lookup(ns("orders"), &hdrs("refuse-x", "another-request")),
        Lookup::Refused(Refusal::PermissionDenied)
    ));
    assert_eq!(c.resolve(&r, q.clone()).await.unwrap_err(), refused);
    assert_eq!(r.calls(), 2, "refused without a resolve");
    clock.advance(Duration::from_nanos(1));
    assert!(matches!(c.lookup(ns("orders"), &q.headers), Lookup::Miss));
    assert_eq!(c.resolve(&r, q).await.unwrap_err(), refused);
    assert_eq!(r.calls(), 3);

    let down = req("boom-x", Some("orders"));
    for n in 4..7 {
        assert_eq!(
            c.resolve(&r, down.clone()).await.unwrap_err(),
            ResolveError::Unavailable(Unavailable::NotConnected)
        );
        assert_eq!(r.calls(), n, "a resolve every time");
        assert!(matches!(
            c.lookup(ns("orders"), &down.headers),
            Lookup::Miss
        ));
    }
}

#[tokio::test]
async fn a_refusal_holds_only_for_its_own_headers_and_namespace() {
    let (c, _) = cache(10_000);
    let r = FakeResolver::new();
    warm(&c, &r).await;
    c.resolve(&r, req("refuse-x", Some("orders")))
        .await
        .unwrap_err();
    assert!(matches!(
        c.lookup(ns("users"), &hdrs("refuse-x", "1")),
        Lookup::Miss
    ));
    assert!(matches!(
        c.lookup(ns("orders"), &hdrs("refuse-y", "1")),
        Lookup::Miss
    ));
    assert!(matches!(
        c.lookup(ns("orders"), &hdrs("acme", "1")),
        Lookup::Fresh(_)
    ));
}

#[tokio::test]
async fn before_any_answer_a_refusal_is_not_cached() {
    let (c, _) = cache(10_000);
    let r = FakeResolver::new();
    let q = req("refuse-x", Some("orders"));
    c.resolve(&r, q.clone()).await.unwrap_err();
    assert!(matches!(c.lookup(ns("orders"), &q.headers), Lookup::Miss));
    c.resolve(&r, q).await.unwrap_err();
    assert_eq!(r.calls(), 2);
}

#[test]
fn invalidating_a_namespace_drops_only_that_grant() {
    let (c, _) = cache(10_000);
    for n in ["orders", "users"] {
        put(&c, &req("acme", Some(n)), |_| {});
    }
    put(&c, &req("beta", Some("orders")), |_| {});
    let acme = TenantId::parse("acme").unwrap();
    let orders = LogicalNamespace::parse("orders").unwrap();
    assert_eq!(c.invalidate(&acme, Some(&orders)), 1);
    assert_eq!(c.invalidate(&acme, Some(&orders)), 0);
    assert!(matches!(
        c.lookup(ns("orders"), &hdrs("acme", "1")),
        Lookup::Miss
    ));
    assert!(matches!(
        c.lookup(ns("users"), &hdrs("acme", "1")),
        Lookup::Fresh(_)
    ));
    assert!(matches!(
        c.lookup(ns("orders"), &hdrs("beta", "1")),
        Lookup::Fresh(_)
    ));
}

#[test]
fn invalidating_a_tenant_drops_all_its_grants_and_no_others() {
    let (c, _) = cache(10_000);
    for n in [Some("orders"), Some("users"), None] {
        put(&c, &req("acme", n), |_| {});
    }
    put(&c, &req("beta", Some("orders")), |_| {});
    let acme = TenantId::parse("acme").unwrap();
    assert_eq!(c.invalidate(&acme, None), 3);
    assert!(matches!(c.lookup(None, &hdrs("acme", "1")), Lookup::Miss));
    assert!(matches!(
        c.lookup(ns("users"), &hdrs("acme", "1")),
        Lookup::Miss
    ));
    assert!(matches!(
        c.lookup(ns("orders"), &hdrs("beta", "1")),
        Lookup::Fresh(_)
    ));
    assert_eq!(c.grants_len(), 1);
}

fn hdr(name: &str, value: &str) -> Header {
    Header {
        name: name.into(),
        value: SecretBytes::from(value.as_bytes()),
    }
}

/// Acme's clients send `x-api-key`; beta's send `authorization`, and the
/// cache has not seen beta's set yet.
#[tokio::test]
async fn one_scheme_s_refusal_never_refuses_a_client_of_another_scheme() {
    let (c, _) = cache(10_000);
    let mut acme = answer(&req("acme", Some("orders")));
    acme.key_headers = KeyHeaders::new(["x-api-key"]).unwrap();
    c.insert(
        &[hdr("x-api-key", "k1")],
        Some(LogicalNamespace::parse("orders").unwrap()),
        acme,
    );
    let refused = Arc::new(Scripted::refusing());
    // A bad bearer token with no x-api-key is refused...
    let bad = ResolveRequest {
        headers: vec![hdr("authorization", "Bearer bad")],
        ..req("ignored", Some("orders"))
    };
    c.resolve(&*refused, bad.clone()).await.unwrap_err();
    // ...but not remembered, since the request lacks a union name: a good
    // beta token on the same namespace is asked about, not refused.
    let good = [hdr("authorization", "Bearer good")];
    assert!(matches!(
        c.lookup(ns("orders"), good.as_slice()),
        Lookup::Miss
    ));
    c.resolve(&*refused, bad).await.unwrap_err();
    assert_eq!(refused.calls(), 2);
    // A request carrying every union name is remembered.
    let keyed = ResolveRequest {
        headers: vec![hdr("x-api-key", "bad")],
        ..req("ignored", Some("orders"))
    };
    c.resolve(&*refused, keyed.clone()).await.unwrap_err();
    assert!(matches!(
        c.lookup(ns("orders"), &keyed.headers),
        Lookup::Refused(_)
    ));
    assert!(matches!(
        c.lookup(ns("orders"), &[hdr("x-api-key", "k1")][..]),
        Lookup::Fresh(_)
    ));
}

/// Refuses everything and counts.
#[derive(Default)]
struct Scripted {
    calls: std::sync::atomic::AtomicU64,
}

impl Scripted {
    fn refusing() -> Self {
        Self::default()
    }

    fn calls(&self) -> u64 {
        self.calls.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl Resolver for Scripted {
    async fn resolve(&self, _: ResolveRequest) -> Result<Resolved, ResolveError> {
        self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Err(ResolveError::Refused(Refusal::Unauthenticated))
    }
}

#[tokio::test]
async fn an_answer_asked_for_before_an_invalidation_is_not_stored() {
    let (c, _) = cache(10_000);
    let r = req("acme", Some("orders"));
    let epoch = c.epoch();
    let acme = TenantId::parse("acme").unwrap();
    let _ = c.invalidate(&acme, None);
    let g = c.insert_since(epoch, &r.headers, r.logical_namespace.clone(), answer(&r));
    assert_eq!(g.tenant().as_str(), "acme", "returned to its caller");
    assert_eq!(c.grants_len(), 0, "but not stored");
    c.resolve(&FakeResolver::new(), r.clone()).await.unwrap();
    assert!(matches!(
        c.lookup(ns("orders"), &r.headers),
        Lookup::Fresh(_)
    ));
}
