//! Tier 1 tests for the cache. Time is a `FakeClock`; answers come from the
//! mock's prefix table, so a tenant behaves as it does in Docker tests.

use std::sync::Arc;
use std::time::Duration;

use tpx_core::{FakeClock, Header, LogicalNamespace, ResolveRequest, Resolved, Route, SecretBytes};
use tpx_testkit::resolver::prefix_plan;

use super::*;

pub(crate) fn hdrs(tenant: &str, request_id: &str) -> Vec<Header> {
    vec![
        Header {
            name: "x-tenant".into(),
            value: SecretBytes::from(tenant.as_bytes()),
        },
        Header {
            name: "x-request-id".into(),
            value: SecretBytes::from(request_id.as_bytes()),
        },
    ]
}

pub(crate) fn req(tenant: &str, ns: Option<&str>) -> ResolveRequest {
    ResolveRequest {
        headers: hdrs(tenant, "r1"),
        logical_namespace: ns.map(|n| LogicalNamespace::parse(n).unwrap()),
        route: if ns.is_some() {
            Route::Query
        } else {
            Route::List
        },
        request_id: None,
    }
}

/// The route a test request names: a query on a namespace, else `List`.
pub(crate) fn rt(ns: Option<LogicalNamespaceRef<'_>>) -> Route {
    if ns.is_some() {
        Route::Query
    } else {
        Route::List
    }
}

impl Cache {
    /// [`Cache::lookup`] for the route [`rt`] picks.
    pub(crate) fn look<H: HeaderSource + ?Sized>(
        &self,
        ns: Option<LogicalNamespaceRef<'_>>,
        headers: &H,
    ) -> Lookup {
        self.lookup(rt(ns), ns, headers)
    }
}

pub(crate) fn answer(r: &ResolveRequest) -> Resolved {
    prefix_plan(r).outcome.unwrap()
}

#[allow(clippy::unnecessary_wraps)] // every call site wants the Option
pub(crate) fn ns(s: &str) -> Option<LogicalNamespaceRef<'_>> {
    Some(LogicalNamespaceRef::parse(s).unwrap())
}

pub(crate) fn cache(capacity: usize) -> (Cache, Arc<FakeClock>) {
    let clock = Arc::new(FakeClock::new());
    let config = CacheConfig {
        capacity,
        ttl_cap: Duration::from_mins(5),
    };
    (Cache::new(config, clock.clone()), clock)
}

pub(crate) fn put(c: &Cache, r: &ResolveRequest, edit: impl FnOnce(&mut Resolved)) {
    let mut a = answer(r);
    edit(&mut a);
    c.insert(r.route, &r.headers, r.logical_namespace.clone(), a);
}

fn tenant_of(l: &Lookup) -> Option<&str> {
    match l {
        Lookup::Fresh(g) => Some(g.tenant().as_str()),
        Lookup::Stale { .. } | Lookup::Refused(_) | Lookup::Miss => None,
    }
}

#[test]
fn an_empty_cache_misses_and_a_stored_answer_hits_for_any_unnamed_header() {
    let (c, _) = cache(10_000);
    assert!(matches!(
        c.look(ns("orders"), &hdrs("acme", "r1")),
        Lookup::Miss
    ));
    let r = req("acme", Some("orders"));
    put(&c, &r, |_| {});
    let hit = c.look(ns("orders"), &hdrs("acme", "r2"));
    assert_eq!(tenant_of(&hit), Some("acme"));
    let Lookup::Fresh(g) = hit else {
        unreachable!()
    };
    assert_eq!(g.logical_namespace().unwrap().as_str(), "orders");
    assert_eq!(
        g.grant().physical_for(Route::Query).unwrap().as_str(),
        "t_acme__orders"
    );
    // Another tenant, another namespace and List all miss.
    assert!(matches!(
        c.look(ns("orders"), &hdrs("beta", "r1")),
        Lookup::Miss
    ));
    assert!(matches!(
        c.look(ns("users"), &hdrs("acme", "r1")),
        Lookup::Miss
    ));
    assert!(matches!(c.look(None, &hdrs("acme", "r1")), Lookup::Miss));
}

#[test]
fn list_grants_are_cached_apart_from_namespace_grants() {
    let (c, _) = cache(10_000);
    put(&c, &req("acme", None), |_| {});
    let Lookup::Fresh(g) = c.look(None, &hdrs("acme", "r9")) else {
        panic!("list grant not cached")
    };
    assert!(g.logical_namespace().is_none());
    assert_eq!(g.grant().list_prefix().unwrap().as_str(), "t_acme__");
}

fn is_stale(l: &Lookup) -> bool {
    matches!(l, Lookup::Stale { .. })
}

const NS: Duration = Duration::from_nanos(1);

#[test]
fn a_grant_is_fresh_for_its_ttl_then_stale_for_one_cap_then_gone() {
    let (c, clock) = cache(10_000);
    let r = req("acme", Some("orders"));
    put(&c, &r, |a| {
        a.grant.ttl = Duration::from_secs(10);
        a.fingerprint_ttl = Duration::from_mins(10); // capped to 5 min
    });
    clock.advance(Duration::from_secs(9));
    assert_eq!(tenant_of(&c.look(ns("orders"), &r.headers)), Some("acme"));
    clock.advance(Duration::from_secs(1));
    assert!(is_stale(&c.look(ns("orders"), &r.headers)));
    clock.advance(Duration::from_nanos(290 * 1_000_000_000 - 1));
    assert!(is_stale(&c.look(ns("orders"), &r.headers)));
    // The fingerprint's 5 min are up: with the resolver answering it does
    // not serve stale.
    clock.advance(NS);
    assert!(matches!(c.look(ns("orders"), &r.headers), Lookup::Miss));
    // In an outage it does, until the grant's stale end: 10 s plus the cap.
    c.set_resolver_down(true);
    clock.advance(Duration::from_nanos(10 * 1_000_000_000 - 1));
    assert!(is_stale(&c.look(ns("orders"), &r.headers)));
    clock.advance(NS);
    assert!(matches!(c.look(ns("orders"), &r.headers), Lookup::Miss));
}

#[test]
fn ttls_are_capped() {
    let (c, clock) = cache(10_000);
    let r = req("acme", Some("orders"));
    put(&c, &r, |a| {
        a.grant.ttl = Duration::from_hours(24);
        a.fingerprint_ttl = Duration::from_hours(24);
    });
    clock.advance(Duration::from_nanos(300 * 1_000_000_000 - 1));
    assert!(matches!(c.look(ns("orders"), &r.headers), Lookup::Fresh(_)));
    clock.advance(NS);
    assert!(matches!(c.look(ns("orders"), &r.headers), Lookup::Miss));
    c.set_resolver_down(true);
    assert!(is_stale(&c.look(ns("orders"), &r.headers)));
    clock.advance(Duration::from_mins(5));
    assert!(matches!(c.look(ns("orders"), &r.headers), Lookup::Miss));
}

#[test]
fn a_fingerprint_past_its_ttl_serves_only_in_an_outage() {
    let (c, clock) = cache(10_000);
    let r = req("acme", Some("orders"));
    put(&c, &r, |a| a.fingerprint_ttl = Duration::from_secs(2));
    clock.advance(Duration::from_secs(2));
    assert!(matches!(c.look(ns("orders"), &r.headers), Lookup::Miss));
    c.set_resolver_down(true);
    assert!(is_stale(&c.look(ns("orders"), &r.headers)));
    c.set_resolver_down(false);
    assert!(matches!(c.look(ns("orders"), &r.headers), Lookup::Miss));
    c.set_resolver_down(true);
    clock.advance(Duration::from_mins(5));
    assert!(matches!(c.look(ns("orders"), &r.headers), Lookup::Miss));
}

#[test]
fn zero_ttls_are_not_stored() {
    let (c, _) = cache(10_000);
    let r = req("acme", Some("orders"));
    put(&c, &r, |a| a.grant.ttl = Duration::ZERO);
    assert_eq!(c.grants_len(), 0);
    assert!(matches!(c.look(ns("orders"), &r.headers), Lookup::Miss));
    // A grant is found only through its fingerprint (ADR 0034).
    put(&c, &r, |a| a.fingerprint_ttl = Duration::ZERO);
    assert_eq!(c.grants_len(), 0);
    assert!(matches!(c.look(ns("orders"), &r.headers), Lookup::Miss));
}

#[test]
fn a_new_key_header_set_is_tried_alongside_the_old_one() {
    let (c, _) = cache(10_000);
    let r = req("acme", Some("orders"));
    put(&c, &r, |_| {});
    let mut beta = answer(&req("beta", Some("orders")));
    beta.key_headers = tpx_core::KeyHeaders::new(["x-request-id"]).unwrap();
    c.insert(
        Route::Query,
        &hdrs("ignored", "beta-key"),
        r.logical_namespace.clone(),
        beta,
    );
    assert_eq!(
        tenant_of(&c.look(ns("orders"), &hdrs("acme", "x"))),
        Some("acme")
    );
    assert_eq!(
        tenant_of(&c.look(ns("orders"), &hdrs("nobody", "beta-key"))),
        Some("beta")
    );
}

#[test]
fn past_the_set_bound_answers_are_returned_but_not_cached_under_the_set() {
    let (c, _) = cache(10_000);
    let r = req("acme", Some("orders"));
    for i in 0..crate::MAX_KEY_SETS {
        put(&c, &r, |a| {
            a.key_headers = tpx_core::KeyHeaders::new([format!("x-{i}")]).unwrap();
        });
    }
    let mut late = answer(&r);
    late.key_headers = tpx_core::KeyHeaders::new(["x-tenant"]).unwrap();
    let g = c.insert(r.route, &r.headers, r.logical_namespace.clone(), late);
    assert_eq!(g.tenant().as_str(), "acme");
    // The ninth set was not remembered and no fingerprint was stored under
    // it: a request whose x-0..x-7 values match none of the stored ones
    // (all were absent) misses, though its x-tenant is the late answer's.
    let mut h = hdrs("acme", "r1");
    for i in 0..crate::MAX_KEY_SETS {
        h.push(Header {
            name: format!("x-{i}").into(),
            value: SecretBytes::from(&b"v"[..]),
        });
    }
    assert!(matches!(c.look(ns("orders"), &h), Lookup::Miss));
    assert!(matches!(
        c.look(ns("orders"), &hdrs("acme", "r1")),
        Lookup::Fresh(_)
    ));
    assert_eq!(c.with_key_sets(|s| s.sets().len()), crate::MAX_KEY_SETS);
}

/// P06-AC7: a full cache evicts an old entry and stores the new one.
#[test]
fn p06_ac7_a_full_cache_evicts_and_stores_the_new_entry() {
    // One slot per shard: every new key in a used shard evicts.
    let (c, clock) = cache(1);
    let mut stored = Vec::new();
    for i in 0..200 {
        let name = format!("acme{i}");
        let r = req(&name, Some("orders"));
        put(&c, &r, |_| {});
        clock.advance(Duration::from_millis(1));
        stored.push(name);
        let newest = c.look(ns("orders"), &hdrs(stored.last().unwrap(), "r"));
        assert!(
            matches!(newest, Lookup::Fresh(_)),
            "the new entry is stored"
        );
    }
    assert!(c.grants_len() <= crate::shard::SHARDS);
    assert!(c.stats().evictions > 0);
    let misses = stored
        .iter()
        .filter(|t| matches!(c.look(ns("orders"), &hdrs(t, "r")), Lookup::Miss))
        .count();
    assert!(misses > 0, "older entries were evicted");
}
