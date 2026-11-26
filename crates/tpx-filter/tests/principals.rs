//! The cache's reuse of resolver answers across callers and routes
//! (ADR 0034), through the brain: a resolver that decides per caller and per
//! route is obeyed on every request, cached or not.
// Test fixtures: a bad literal should fail the test loudly.
#![allow(clippy::unwrap_used)]

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use tpx_cache::{Cache, CacheConfig};
use tpx_core::{
    Credential, FakeClock, Grant, KeyHeaders, ListPrefix, Permissions, PhysicalNamespace, Refusal,
    Region, ResolveError, ResolveRequest, Resolved, Resolver, Route, SecretString, TenantId,
};
use tpx_filter::fake::{FakeActions, FakeSpawner};
use tpx_filter::{Brain, CREDENTIAL_STATE, Filter, FilterConfig, HeadersStatus};

/// A resolver that decides per route and per principal, as a real one
/// may: `authorization: reader` may only read and has no delete;
/// `authorization: admin` may delete and uses another upstream key.
#[derive(Default)]
struct PerRoute {
    calls: AtomicU64,
}

fn grant(perms: Permissions, secret: &str) -> Grant {
    Grant {
        physical_namespace: Some(PhysicalNamespace::parse("t_acme__orders").unwrap()),
        list_prefix: Some(ListPrefix::parse("t_acme__").unwrap()),
        region: Region::parse("local").unwrap(),
        upstream: Credential::SecretRef(secret.into()),
        kms: None,
        permissions: perms,
        ttl: Duration::from_mins(1),
    }
}

impl Resolver for PerRoute {
    async fn resolve(&self, req: ResolveRequest) -> Result<Resolved, ResolveError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let who = req
            .headers
            .iter()
            .find(|h| &*h.name == "authorization")
            .map(|h| h.value.expose().to_vec())
            .unwrap_or_default();
        let (perms, secret) = match who.as_slice() {
            b"reader" => {
                // Read-only principal: refuse every mutating route.
                if matches!(
                    req.route,
                    Route::Write
                        | Route::DeleteNamespace
                        | Route::UpdateSchema
                        | Route::PatchMetadata
                        | Route::AsyncCopy
                ) {
                    return Err(ResolveError::Refused(Refusal::PermissionDenied));
                }
                (Permissions::default(), "reader-key")
            }
            b"admin" => (Permissions::ALL, "admin-key"),
            // May mutate, but its grant does not allow deleting a namespace.
            b"writer" => (Permissions::default(), "writer-key"),
            _ => return Err(ResolveError::Refused(Refusal::Unauthenticated)),
        };
        let mut g = grant(perms, secret);
        if req.logical_namespace.is_none() {
            g.physical_namespace = None;
        }
        Ok(Resolved {
            tenant: TenantId::parse("acme").unwrap(),
            key_headers: KeyHeaders::new(["authorization"]).unwrap(),
            fingerprint_ttl: Duration::from_mins(1),
            grant: g,
        })
    }
}

struct Rig {
    brain: Arc<Brain<PerRoute>>,
    spawner: Arc<FakeSpawner>,
    resolver: Arc<PerRoute>,
}

fn rig() -> Rig {
    let clock = Arc::new(FakeClock::new());
    let spawner = Arc::new(FakeSpawner::new());
    let resolver = Arc::new(PerRoute::default());
    let key = |r: &str| (r.to_owned(), SecretString::from(format!("tpuf-{r}")));
    let settings = FilterConfig::default().settings(HashMap::from([
        key("reader-key"),
        key("admin-key"),
        key("writer-key"),
    ]));
    let brain = Brain::new(
        Cache::new(CacheConfig::default(), clock.clone()),
        Arc::clone(&resolver),
        spawner.clone(),
        clock,
        settings,
    );
    Rig {
        brain,
        spawner,
        resolver,
    }
}

async fn send(rig: &Rig, a: &mut FakeActions) -> Filter<PerRoute> {
    let mut f = rig.brain.filter();
    if f.on_request_headers(a, true) == HeadersStatus::Stop && f.is_resolving() {
        rig.spawner.run().await;
        f.on_scheduled(a);
    }
    f
}

fn req(method: &str, path: &str, who: &str) -> FakeActions {
    FakeActions::request(method, path, &[("authorization", who)])
}

fn status(a: &FakeActions) -> Option<u16> {
    a.local_reply.map(|r| r.status)
}

/// The resolver refuses `reader` on the write route. After a query by the
/// same principal, a schema update (no body needed) must still be refused:
/// the resolver never saw it.
#[tokio::test]
async fn p14_ac2_a_read_grant_is_not_reused_for_a_route_the_resolver_refuses() {
    let rig = rig();
    let mut q = req("GET", "/v1/namespaces/orders/schema", "reader");
    send(&rig, &mut q).await;
    assert_eq!(status(&q), None, "the read is routed");
    let mut w = req("POST", "/v1/namespaces/orders/schema", "reader");
    let mut f = rig.brain.filter();
    assert_eq!(f.on_request_headers(&mut w, false), HeadersStatus::Stop);
    assert!(f.is_resolving(), "the cached read grant must not serve it");
    rig.spawner.run().await;
    f.on_scheduled(&mut w);
    assert_eq!(status(&w), Some(403), "the resolver refused the mutation");
    assert_eq!(rig.resolver.calls.load(Ordering::SeqCst), 2);
}

/// A refusal for one route must not refuse other routes of the same
/// namespace and principal.
#[tokio::test]
async fn p14_ac3_a_refusal_for_one_route_does_not_refuse_the_others() {
    let rig = rig();
    // Learn the key set on another namespace.
    let mut warm = req("GET", "/v1/namespaces/other/schema", "reader");
    send(&rig, &mut warm).await;
    assert_eq!(status(&warm), None);
    // The resolver refuses the mutation: 403, negatively cached.
    let mut del = req("DELETE", "/v2/namespaces/orders", "reader");
    send(&rig, &mut del).await;
    assert_eq!(status(&del), Some(403));
    // The same principal reads the same namespace: the resolver would say yes.
    let mut read = req("GET", "/v1/namespaces/orders/schema", "reader");
    send(&rig, &mut read).await;
    assert_eq!(
        status(&read),
        None,
        "a read the resolver allows was answered from the delete's negative entry"
    );
}

/// Two principals of one tenant with different grants: each request must be
/// served with its own principal's grant, never the other's.
#[tokio::test]
async fn p14_ac1_a_principal_never_gets_another_principals_grant() {
    let rig = rig();
    let mut r1 = req("GET", "/v1/namespaces/orders/schema", "reader");
    send(&rig, &mut r1).await;
    assert_eq!(
        r1.filter_state.get(CREDENTIAL_STATE).map(Vec::as_slice),
        Some(&b"tpuf-reader-key"[..])
    );
    let mut a1 = req("GET", "/v1/namespaces/orders/schema", "admin");
    send(&rig, &mut a1).await;
    assert_eq!(
        a1.filter_state.get(CREDENTIAL_STATE).map(Vec::as_slice),
        Some(&b"tpuf-admin-key"[..])
    );
    // The reader again: a cache hit on the reader's fingerprint.
    let mut r2 = req("GET", "/v1/namespaces/orders/schema", "reader");
    send(&rig, &mut r2).await;
    let key = r2.filter_state.get(CREDENTIAL_STATE).cloned();
    assert_eq!(
        key.as_deref(),
        Some(&b"tpuf-reader-key"[..]),
        "the reader was sent upstream with {:?}",
        key.clone().map(String::from_utf8)
    );
    assert_eq!(
        rig.resolver.calls.load(Ordering::SeqCst),
        2,
        "the reader's second read is a cache hit"
    );
    // And the reader's delete, which its grant does not permit.
    let mut d = req("DELETE", "/v2/namespaces/orders", "reader");
    send(&rig, &mut d).await;
    assert_eq!(
        status(&d),
        Some(403),
        "the reader's DELETE was routed to {:?} with the admin's permissions",
        d.header(":path")
    );
}

/// A cached mutation grant still carries its own permissions: a principal
/// whose grant allows schema updates but not deletes is refused a delete
/// from the cache, without asking the resolver again.
#[tokio::test]
async fn p14_ac1_a_cached_grant_keeps_its_principals_permissions() {
    let rig = rig();
    let mut w = req("POST", "/v1/namespaces/orders/schema", "writer");
    send(&rig, &mut w).await;
    assert_eq!(status(&w), None, "the schema update is routed");
    let mut d = req("DELETE", "/v2/namespaces/orders", "writer");
    send(&rig, &mut d).await;
    assert_eq!(status(&d), Some(403), "the grant does not allow deletes");
    assert_eq!(
        rig.resolver.calls.load(Ordering::SeqCst),
        1,
        "the delete was decided from the cached grant"
    );
}
