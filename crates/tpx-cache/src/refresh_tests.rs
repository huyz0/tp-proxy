//! Stale-while-revalidate and serve-stale-on-outage.

use std::time::Duration;

use tpx_core::{ResolveError, Unavailable};
use tpx_testkit::FakeResolver;

use crate::Lookup;
use crate::cache::tests::{cache, ns, put, req};

const FRESH: Duration = Duration::from_secs(10);

/// A grant that goes stale while its fingerprint (the client's
/// credential) is still good: the usual stale-while-revalidate case.
fn short(a: &mut tpx_core::Resolved) {
    a.grant.ttl = FRESH;
    a.fingerprint_ttl = Duration::from_mins(5);
}

/// P06-AC4: a stale grant is served at once and one refresh starts.
#[tokio::test]
async fn p06_ac4_a_stale_grant_is_served_and_exactly_one_refresh_starts() {
    let (c, clock) = cache(10_000);
    let r = req("acme", Some("orders"));
    put(&c, &r, short);
    clock.advance(FRESH);
    let mut tickets = Vec::new();
    for _ in 0..100 {
        let Lookup::Stale { grant, refresh } = c.lookup(ns("orders"), &r.headers) else {
            panic!("a stale grant is served")
        };
        assert_eq!(grant.tenant().as_str(), "acme");
        tickets.extend(refresh);
    }
    assert_eq!(tickets.len(), 1, "exactly one refresh");
    let resolver = FakeResolver::new();
    let ticket = tickets.pop().unwrap();
    assert!(format!("{ticket:?}").starts_with("Refresh { fingerprint: Fingerprint("));
    c.refresh(&resolver, r.clone(), ticket).await;
    assert_eq!(resolver.calls(), 1);
    assert!(matches!(
        c.lookup(ns("orders"), &r.headers),
        Lookup::Fresh(_)
    ));
}

#[tokio::test]
async fn a_dropped_ticket_lets_the_next_lookup_refresh() {
    let (c, clock) = cache(10_000);
    let r = req("acme", Some("orders"));
    put(&c, &r, short);
    clock.advance(FRESH);
    let Lookup::Stale { refresh, .. } = c.lookup(ns("orders"), &r.headers) else {
        panic!()
    };
    drop(refresh);
    let Lookup::Stale { refresh, .. } = c.lookup(ns("orders"), &r.headers) else {
        panic!()
    };
    assert!(refresh.is_some(), "the right came back");
    // A ticket for an entry that has since been replaced does not clear the
    // new entry's mark.
    let old = refresh.unwrap();
    put(&c, &r, short);
    clock.advance(FRESH);
    let Lookup::Stale { refresh: new, .. } = c.lookup(ns("orders"), &r.headers) else {
        panic!()
    };
    assert!(new.is_some());
    drop(old);
    let Lookup::Stale { refresh, .. } = c.lookup(ns("orders"), &r.headers) else {
        panic!()
    };
    assert!(refresh.is_none(), "the new ticket is still out");
}

/// P06-AC5: an outage serves the stale grant until `stale_until`, then not.
#[tokio::test]
async fn p06_ac5_an_outage_serves_stale_until_stale_until_then_unavailable() {
    let (c, clock) = cache(10_000);
    let r = req("acme", Some("orders"));
    put(&c, &r, short);
    let resolver = FakeResolver::new();
    resolver.set_down(true);
    clock.advance(FRESH);
    for _ in 0..3 {
        let Lookup::Stale { grant, refresh } = c.lookup(ns("orders"), &r.headers) else {
            panic!("served stale while the resolver is down")
        };
        assert_eq!(grant.tenant().as_str(), "acme");
        c.refresh(&resolver, r.clone(), refresh.unwrap()).await;
    }
    assert_eq!(c.stats().refresh_errors, 3);
    // stale_until is fresh_until plus the cap.
    clock.advance(Duration::from_mins(5).saturating_sub(Duration::from_nanos(1)));
    assert!(matches!(
        c.lookup(ns("orders"), &r.headers),
        Lookup::Stale { .. }
    ));
    clock.advance(Duration::from_nanos(1));
    assert!(matches!(c.lookup(ns("orders"), &r.headers), Lookup::Miss));
    assert_eq!(
        c.resolve(&resolver, r.clone()).await.unwrap_err(),
        ResolveError::Unavailable(Unavailable::NotConnected)
    );
}

#[tokio::test]
async fn a_refused_refresh_unmaps_the_request_but_keeps_the_grant() {
    let (c, clock) = cache(10_000);
    // The refuse- prefix refuses, so put a grant that a refresh will lose.
    let r = req("refuse-acme", Some("orders"));
    let ok = req("acme", Some("orders"));
    let answer = crate::cache::tests::answer(&ok);
    let mut a = answer;
    short(&mut a);
    c.insert(&r.headers, r.logical_namespace.clone(), a);
    clock.advance(FRESH);
    let Lookup::Stale { refresh, .. } = c.lookup(ns("orders"), &r.headers) else {
        panic!()
    };
    c.refresh(&FakeResolver::new(), r.clone(), refresh.unwrap())
        .await;
    assert!(matches!(
        c.lookup(ns("orders"), &r.headers),
        Lookup::Refused(tpx_core::Refusal::PermissionDenied)
    ));
    assert_eq!(c.grants_len(), 1);
}

#[test]
fn the_refresh_future_and_its_ticket_are_send() {
    fn send<T: Send + 'static>(_: &T) {}
    fn send_ref<T: Send>(_: &T) {}
    let (c, clock) = cache(1);
    let r = req("acme", None);
    put(&c, &r, short);
    clock.advance(FRESH);
    let Lookup::Stale {
        refresh: Some(ticket),
        ..
    } = c.lookup(None, &r.headers)
    else {
        panic!()
    };
    send(&ticket);
    let resolver = FakeResolver::new();
    let f = c.refresh(&resolver, r, ticket);
    send_ref(&f);
}

#[tokio::test]
async fn a_miss_that_finds_the_resolver_down_serves_a_stale_fingerprint() {
    let (c, clock) = cache(10_000);
    let r = req("acme", Some("orders"));
    put(&c, &r, |a| {
        a.grant.ttl = FRESH;
        a.fingerprint_ttl = FRESH;
    });
    clock.advance(FRESH);
    // The credential's time is up and the resolver is believed up: miss.
    assert!(matches!(c.lookup(ns("orders"), &r.headers), Lookup::Miss));
    let resolver = FakeResolver::new();
    resolver.set_down(true);
    let g = c.resolve(&resolver, r.clone()).await.unwrap();
    assert_eq!(g.tenant().as_str(), "acme", "served stale in the outage");
    assert!(matches!(
        c.lookup(ns("orders"), &r.headers),
        Lookup::Stale { .. }
    ));
    // Back up: the next refresh answers and the entry is fresh again.
    resolver.set_down(false);
    let Lookup::Stale { refresh, .. } = c.lookup(ns("orders"), &r.headers) else {
        panic!()
    };
    c.refresh(&resolver, r.clone(), refresh.unwrap()).await;
    assert!(matches!(
        c.lookup(ns("orders"), &r.headers),
        Lookup::Fresh(_)
    ));
}
