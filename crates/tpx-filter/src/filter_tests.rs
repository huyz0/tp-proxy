use std::sync::Arc;
use std::time::Duration;

use tpx_cache::{Cache, CacheConfig};
use tpx_core::{
    Credential, ErrorCode, FakeClock, Grant, KeyHeaders, Permissions, Region, ResolveError,
    ResolveRequest, Resolved, Resolver, SecretString, TenantId,
};
use tpx_testkit::FakeResolver;

use super::*;
use crate::BodyStatus;
use crate::fake::{FakeActions, FakeSpawner};

pub(crate) struct Rig<R> {
    pub(crate) brain: Arc<Brain<R>>,
    pub(crate) spawner: Arc<FakeSpawner>,
    pub(crate) clock: Arc<FakeClock>,
    pub(crate) resolver: Arc<R>,
}

pub(crate) fn rig_with<R: Resolver + 'static>(resolver: R, settings: Settings) -> Rig<R> {
    let clock = Arc::new(FakeClock::new());
    let spawner = Arc::new(FakeSpawner::new());
    let resolver = Arc::new(resolver);
    let cache = Cache::new(CacheConfig::default(), clock.clone());
    let brain = Brain::new(
        cache,
        Arc::clone(&resolver),
        spawner.clone(),
        clock.clone(),
        settings,
    );
    Rig {
        brain,
        spawner,
        clock,
        resolver,
    }
}

/// The key each test `secret_ref` maps to.
pub(crate) const UPSTREAM_KEY: &str = "tpuf-upstream-key";

/// Settings that hold a key for the mock's `tpuf-local` and for `k`.
pub(crate) fn settings() -> Settings {
    let key = |r: &str, k: &str| (r.to_owned(), SecretString::from(k.to_owned()));
    let keys = [key("tpuf-local", UPSTREAM_KEY), key("k", "key-k")];
    let mut s = crate::FilterConfig::default().settings(keys.into());
    s.strip.push("x-api-key".into());
    s
}

pub(crate) fn rig() -> Rig<FakeResolver> {
    rig_with(FakeResolver::new(), settings())
}

pub(crate) fn query(tenant: &str) -> FakeActions {
    FakeActions::request(
        "POST",
        "/v2/namespaces/orders/query",
        &[("x-tenant", tenant), ("x-request-id", "r1")],
    )
}

/// Send `a` through a new filter, finishing a miss's resolve if there is
/// one. Returns the filter for the response phases.
pub(crate) async fn send<R: Resolver + 'static>(rig: &Rig<R>, a: &mut FakeActions) -> Filter<R> {
    let mut f = rig.brain.filter();
    if f.on_request_headers(a, false) == HeadersStatus::Stop && f.is_resolving() {
        rig.spawner.run().await;
        assert_eq!(a.resumes(), 1, "the resolve woke the stream");
        f.on_scheduled(a);
    }
    f
}

/// The local reply's status. Also checks the reply was the last call: from a
/// resumed callback Envoy may free the filter inside it.
pub(crate) fn replied(a: &FakeActions) -> Option<u16> {
    assert_eq!(a.after_reply, [""; 0], "called after the reply");
    a.local_reply.map(|r| r.status)
}

#[tokio::test]
async fn a_miss_pauses_resolves_off_the_worker_then_rewrites_and_continues() {
    let rig = rig();
    let mut a = query("acme");
    let mut f = rig.brain.filter();
    assert_eq!(f.on_request_headers(&mut a, false), HeadersStatus::Stop);
    assert!(f.is_resolving());
    assert_eq!(f.on_request_body(&mut a, false), BodyStatus::Watermark);
    assert_eq!(a.header(":path"), Some("/v2/namespaces/orders/query"));
    assert_eq!(rig.spawner.pending(), 1);
    assert_eq!(rig.resolver.calls(), 0, "nothing ran on the worker");
    rig.clock.advance(Duration::from_millis(7));
    rig.spawner.run().await;
    f.on_scheduled(&mut a);
    assert_eq!(a.continued, 1);
    assert_eq!(f.on_request_body(&mut a, false), BodyStatus::Continue);
    assert_eq!(
        a.header(":path"),
        Some("/v2/namespaces/t_acme__orders/query")
    );
    assert_eq!(a.header(TENANT_HEADER), Some("acme"));
    assert_eq!(a.header(LOGICAL_HEADER), Some("orders"));
    assert_eq!(a.header(PHYSICAL_HEADER), Some("t_acme__orders"));
    assert_eq!(a.header(CLUSTER_HEADER), Some("local"));
    assert_eq!(a.route_cache_clears, 1);
    assert_eq!(a.header_reads.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(
        a.metrics,
        [
            Metric::ResolverLatency(Duration::from_millis(7)),
            Metric::ResolverOutcome("ok"),
            Metric::Request {
                route: Some(Route::Query),
                outcome: Outcome::Routed(CacheResult::Miss)
            }
        ]
    );
    // A second scheduled event changes nothing.
    f.on_scheduled(&mut a);
    assert_eq!(a.continued, 1);
}

#[tokio::test]
async fn a_hit_decides_on_the_worker_without_the_resolver() {
    let rig = rig();
    send(&rig, &mut query("acme")).await;
    let mut a = query("acme");
    let mut f = rig.brain.filter();
    assert_eq!(f.on_request_headers(&mut a, false), HeadersStatus::Continue);
    assert_eq!(rig.spawner.pending(), 0);
    assert_eq!(rig.resolver.calls(), 1);
    assert_eq!(
        a.header(":path"),
        Some("/v2/namespaces/t_acme__orders/query")
    );
    assert_eq!(a.continued, 0, "nothing was stopped");
    assert_eq!(
        a.metrics,
        [Metric::Request {
            route: Some(Route::Query),
            outcome: Outcome::Routed(CacheResult::Hit)
        }]
    );
    // Headers seen twice do nothing more.
    assert_eq!(f.on_request_headers(&mut a, false), HeadersStatus::Continue);
}

#[tokio::test]
async fn tenants_reach_only_their_own_namespace() {
    let rig = rig();
    let mut acme = query("acme");
    let mut globex = query("globex");
    send(&rig, &mut acme).await;
    send(&rig, &mut globex).await;
    assert_eq!(
        acme.header(":path"),
        Some("/v2/namespaces/t_acme__orders/query")
    );
    assert_eq!(
        globex.header(":path"),
        Some("/v2/namespaces/t_globex__orders/query")
    );
}

#[tokio::test]
async fn unknown_routes_are_404_without_a_resolve() {
    let rig = rig();
    for (method, path) in [
        ("GET", "/v2/namespaces/orders/nope"),
        ("PUT", "/v2/namespaces/orders"),
    ] {
        let mut a = FakeActions::request(method, path, &[("x-tenant", "acme")]);
        let mut f = rig.brain.filter();
        assert_eq!(f.on_request_headers(&mut a, false), HeadersStatus::Stop);
        assert_eq!(replied(&a), Some(404), "{method} {path}");
        assert!(a.local_reply.unwrap().body.contains("route_not_supported"));
    }
    let mut a = FakeActions::default();
    rig.brain.filter().on_request_headers(&mut a, false);
    assert_eq!(replied(&a), Some(404));
    assert_eq!(
        a.metrics,
        [Metric::Request {
            route: None,
            outcome: Outcome::Replied(ErrorCode::RouteNotSupported)
        }]
    );
    assert_eq!(rig.spawner.pending(), 0);
    assert_eq!(rig.resolver.calls(), 0);
}

#[tokio::test]
async fn a_refusal_is_403_and_cached_and_an_outage_is_503() {
    let rig = rig();
    // A refusal is cached once the cache knows which headers name a tenant.
    send(&rig, &mut query("acme")).await;
    let mut a = query("refuse-x");
    send(&rig, &mut a).await;
    assert_eq!(replied(&a), Some(403));
    assert!(a.local_reply.unwrap().body.contains("tenant_refused"));
    assert_eq!(a.continued, 0);
    let mut again = query("refuse-x");
    let mut f = rig.brain.filter();
    assert_eq!(f.on_request_headers(&mut again, false), HeadersStatus::Stop);
    assert_eq!(replied(&again), Some(403));
    assert_eq!(rig.resolver.calls(), 2, "the refusal was cached");

    let mut boom = query("boom-x");
    send(&rig, &mut boom).await;
    assert_eq!(replied(&boom), Some(503));
    assert!(
        boom.local_reply
            .unwrap()
            .body
            .contains("resolver_unavailable")
    );
}

#[tokio::test]
async fn a_resolve_that_never_answers_is_503() {
    let rig = rig();
    let mut a = query("acme");
    let mut f = rig.brain.filter();
    f.on_request_headers(&mut a, false);
    rig.spawner.drop_all();
    // The dropped task still wakes the stream, as Envoy would run it.
    assert_eq!(a.resumes(), 1);
    f.on_scheduled(&mut a);
    assert_eq!(replied(&a), Some(503));
}

#[tokio::test]
async fn a_stream_gone_mid_resolve_is_not_resumed_and_the_answer_is_kept() {
    let rig = rig();
    let mut a = query("acme");
    let mut f = rig.brain.filter();
    f.on_request_headers(&mut a, false);
    drop(f);
    rig.spawner.run().await;
    assert_eq!(a.resumes(), 0);
    let mut next = query("acme");
    assert_eq!(
        rig.brain.filter().on_request_headers(&mut next, false),
        HeadersStatus::Continue
    );
}

#[tokio::test]
async fn a_stale_grant_serves_now_and_refreshes_in_the_background() {
    // Stale-while-revalidate applies to a grant whose fingerprint is still
    // good, so the grant's TTL is the shorter one.
    let mut resolver = fixed(Permissions::ALL, true, Credential::SecretRef("k".into()));
    resolver.0.grant.ttl = Duration::from_secs(10);
    let rig = rig_with(resolver, settings());
    send(&rig, &mut query("acme")).await;
    rig.clock.advance(Duration::from_secs(11));
    let mut a = query("acme");
    let mut f = rig.brain.filter();
    assert_eq!(f.on_request_headers(&mut a, false), HeadersStatus::Continue);
    assert_eq!(
        a.metrics,
        [Metric::Request {
            route: Some(Route::Query),
            outcome: Outcome::Routed(CacheResult::Stale)
        }]
    );
    assert_eq!(rig.spawner.pending(), 1, "one refresh");
    assert_eq!(rig.spawner.run().await, 1);
}

#[tokio::test]
async fn client_copies_of_the_proxy_headers_are_replaced_or_removed() {
    let rig = rig();
    let mut a = FakeActions::request(
        "POST",
        "/v2/namespaces/orders/query",
        &[
            ("x-tenant", "acme"),
            ("x-tpx-cluster", "evil"),
            ("x-tpx-tenant", "globex"),
            ("x-tpx-whatever", "1"),
        ],
    );
    send(&rig, &mut a).await;
    assert_eq!(a.header(CLUSTER_HEADER), Some("local"));
    assert_eq!(a.header(TENANT_HEADER), Some("acme"));
    assert_eq!(a.header("x-tpx-whatever"), None);
}

#[tokio::test]
async fn list_forces_the_tenant_prefix_and_names_no_namespace() {
    let rig = rig();
    let mut a = FakeActions::request(
        "GET",
        "/v1/namespaces?prefix=ord&page_size=5",
        &[("x-tenant", "acme"), ("x-tpx-logical-ns", "spoof")],
    );
    send(&rig, &mut a).await;
    assert_eq!(
        a.header(":path"),
        Some("/v1/namespaces?prefix=t_acme__ord&page_size=5")
    );
    assert_eq!(a.header(LOGICAL_HEADER), None);
    assert_eq!(a.header(PHYSICAL_HEADER), None);
    assert_eq!(a.header(TENANT_HEADER), Some("acme"));
}

/// Answers every request with one fixed grant.
pub(crate) struct FixedResolver(pub(crate) Resolved);

impl Resolver for FixedResolver {
    async fn resolve(&self, req: ResolveRequest) -> Result<Resolved, ResolveError> {
        let mut r = self.0.clone();
        if req.logical_namespace.is_none() {
            r.grant.physical_namespace = None;
        }
        Ok(r)
    }
}

pub(crate) fn fixed(
    permissions: Permissions,
    list_prefix: bool,
    upstream: Credential,
) -> FixedResolver {
    FixedResolver(Resolved {
        tenant: TenantId::parse("acme").unwrap(),
        key_headers: KeyHeaders::new(["x-tenant"]).unwrap(),
        fingerprint_ttl: Duration::from_mins(1),
        grant: Grant {
            physical_namespace: Some(tpx_core::PhysicalNamespace::parse("t_acme__orders").unwrap()),
            list_prefix: list_prefix.then(|| tpx_core::ListPrefix::parse("t_acme__").unwrap()),
            region: Region::parse("b").unwrap(),
            upstream,
            kms: None,
            permissions,
            ttl: Duration::from_mins(1),
        },
    })
}

#[tokio::test]
async fn a_route_the_grant_does_not_permit_is_403() {
    let rig = rig_with(
        fixed(
            Permissions::default(),
            true,
            Credential::SecretRef("k".into()),
        ),
        settings(),
    );
    let mut a = FakeActions::request("DELETE", "/v2/namespaces/orders", &[("x-tenant", "acme")]);
    send(&rig, &mut a).await;
    assert_eq!(replied(&a), Some(403));
    assert!(
        a.local_reply
            .unwrap()
            .body
            .contains("operation_not_permitted")
    );
    assert_eq!(
        a.header(":path"),
        Some("/v2/namespaces/orders"),
        "untouched"
    );
    let mut ok = query("acme");
    send(&rig, &mut ok).await;
    assert_eq!(
        ok.header(CLUSTER_HEADER),
        Some("b"),
        "region b selects cluster b"
    );
}

#[tokio::test]
async fn a_grant_without_a_list_prefix_cannot_serve_list() {
    let rig = rig_with(
        fixed(Permissions::ALL, false, Credential::SecretRef("k".into())),
        settings(),
    );
    let mut a = FakeActions::request("GET", "/v1/namespaces", &[("x-tenant", "acme")]);
    send(&rig, &mut a).await;
    assert_eq!(replied(&a), Some(502));
    assert!(a.local_reply.unwrap().body.contains("invalid_grant"));
}

#[test]
fn debug_names_the_state_only() {
    let rig = rig();
    let f = rig.brain.filter();
    assert_eq!(format!("{f:?}"), r#"Filter { state: "start", .. }"#);
    assert!(format!("{:?}", rig.brain).starts_with("Brain"));
    assert_eq!(rig.brain.cache().stats().misses, 0);
}
