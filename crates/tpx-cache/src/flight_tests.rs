//! Singleflight under Tokio's paused clock: resolves that wait cost no real
//! time, and a hang shows up as a timeout rather than a stuck test.

use std::sync::Arc;
use std::time::Duration;

use tokio::time::timeout;
use tpx_core::{Refusal, ResolveError, ResolveRequest, Resolved, Resolver, Unavailable};
use tpx_testkit::FakeResolver;

use crate::cache::tests::{cache, hdrs, ns, req};
use crate::{Cache, Lookup};

/// Wraps `FakeResolver`, whose `slow-<ms>-` tenants supply the wait. The
/// first call never finishes when `hang_first` is set; every answer becomes
/// a refusal with `refuse`, or a deadline with `down`.
#[derive(Default)]
struct Scripted {
    inner: FakeResolver,
    hang_first: bool,
    refuse: bool,
    down: bool,
    /// Fail with this gRPC status, which is not a transport failure.
    status: Option<i32>,
}

impl Scripted {
    fn calls(&self) -> u64 {
        self.inner.calls()
    }
}

impl Resolver for Scripted {
    async fn resolve(&self, req: ResolveRequest) -> Result<Resolved, ResolveError> {
        let first = self.inner.calls() == 0;
        let out = self.inner.resolve(req).await;
        if self.hang_first && first {
            std::future::pending::<()>().await;
        }
        if self.refuse {
            return Err(ResolveError::Refused(Refusal::PermissionDenied));
        }
        if self.down {
            return Err(ResolveError::Unavailable(Unavailable::DeadlineExceeded));
        }
        if let Some(code) = self.status {
            return Err(ResolveError::Unavailable(Unavailable::Status(code)));
        }
        out
    }
}

fn storm<R: Resolver + 'static>(
    shared: &Cache,
    resolver: &Arc<R>,
    tenant: &str,
    count: usize,
) -> Vec<tokio::task::JoinHandle<Result<String, ResolveError>>> {
    (0..count)
        .map(|i| {
            let (cache, resolver) = (shared.clone(), Arc::clone(resolver));
            let mut q = req(tenant, Some("orders"));
            q.headers = hdrs(tenant, &format!("req-{i}"));
            tokio::spawn(async move {
                let grant = cache.resolve(&*resolver, q).await?;
                Ok(grant.tenant().as_str().to_owned())
            })
        })
        .collect()
}

/// P06-AC1: a cold storm of 1,000 misses costs one resolve.
#[tokio::test(start_paused = true)]
async fn p06_ac1_a_thousand_concurrent_misses_cost_one_resolve() {
    let (c, _) = cache(10_000);
    let r = Arc::new(FakeResolver::new());
    let tasks = storm(&c, &r, "slow-50-acme", 1_000);
    for t in tasks {
        assert_eq!(t.await.unwrap().unwrap(), "slow-50-acme");
    }
    assert_eq!(r.calls(), 1);
    assert!(matches!(
        c.lookup(ns("orders"), &hdrs("slow-50-acme", "later")),
        Lookup::Fresh(_)
    ));
}

/// P06-AC2: a dropped leader hands over; nobody hangs.
#[tokio::test(start_paused = true)]
async fn p06_ac2_a_dropped_leader_hands_over_and_no_follower_hangs() {
    let (c, _) = cache(10_000);
    let r = Arc::new(Scripted {
        hang_first: true,
        ..Scripted::default()
    });
    let leader = storm(&c, &r, "slow-5-acme", 1).remove(0);
    tokio::task::yield_now().await;
    assert_eq!(r.calls(), 1, "the leader is resolving");
    let followers = storm(&c, &r, "slow-5-acme", 50);
    tokio::task::yield_now().await;
    leader.abort();
    for f in followers {
        let got = timeout(Duration::from_secs(5), f).await.expect("no hang");
        assert_eq!(got.unwrap().unwrap(), "slow-5-acme");
    }
    assert_eq!(r.calls(), 2, "one new leader");
}

#[tokio::test(start_paused = true)]
async fn followers_share_a_transport_failure_rather_than_queueing() {
    let (c, _) = cache(10_000);
    let up = Arc::new(FakeResolver::new());
    // Learn the x-tenant set, so the flight key holds the tenant.
    for t in storm(&c, &up, "acme", 1) {
        assert_eq!(t.await.unwrap().unwrap(), "acme");
    }
    let down = Arc::new(Scripted {
        down: true,
        ..Scripted::default()
    });
    for t in storm(&c, &down, "slow-50-beta", 20) {
        assert_eq!(
            t.await.unwrap().unwrap_err(),
            ResolveError::Unavailable(Unavailable::DeadlineExceeded)
        );
    }
    assert_eq!(down.calls(), 1);
    // Nothing was cached, so the next miss resolves again.
    for t in storm(&c, &up, "beta", 1) {
        assert_eq!(t.await.unwrap().unwrap(), "beta");
    }
    assert_eq!(up.calls(), 2);
}

#[tokio::test(start_paused = true)]
async fn followers_ask_for_themselves_after_a_failure_that_is_not_transport() {
    let (c, _) = cache(10_000);
    let up = Arc::new(FakeResolver::new());
    for t in storm(&c, &up, "acme", 1) {
        assert_eq!(t.await.unwrap().unwrap(), "acme");
    }
    let failing = Arc::new(Scripted {
        status: Some(13),
        ..Scripted::default()
    });
    for t in storm(&c, &failing, "slow-50-gamma", 3) {
        assert_eq!(
            t.await.unwrap().unwrap_err(),
            ResolveError::Unavailable(Unavailable::Status(13))
        );
    }
    // A status may be the leader's own request's fault, so nobody else
    // takes it: each follower resolved again.
    assert_eq!(failing.calls(), 3);
}

#[tokio::test(start_paused = true)]
async fn on_a_cold_cache_followers_do_not_share_a_failure_across_tenants() {
    let (c, _) = cache(10_000);
    let down = Arc::new(Scripted {
        down: true,
        ..Scripted::default()
    });
    // The cold key is the namespace alone; one tenant's timeout must not
    // become every tenant's, so each follower asks for itself.
    for t in storm(&c, &down, "slow-50-acme", 3) {
        t.await.unwrap().unwrap_err();
    }
    assert_eq!(down.calls(), 3);
}

#[tokio::test(start_paused = true)]
async fn on_a_cold_cache_followers_do_not_take_another_request_s_refusal() {
    let (c, _) = cache(10_000);
    let r = Arc::new(Scripted {
        refuse: true,
        ..Scripted::default()
    });
    for t in storm(&c, &r, "slow-10-acme", 3) {
        assert_eq!(
            t.await.unwrap().unwrap_err(),
            ResolveError::Refused(Refusal::PermissionDenied)
        );
    }
    // No key set is known yet, so each follower asked for itself.
    assert_eq!(r.calls(), 3);
}

#[tokio::test(start_paused = true)]
async fn a_leader_that_finds_the_answer_already_cached_does_not_resolve() {
    let (c, _) = cache(10_000);
    let r = Arc::new(FakeResolver::new());
    let first = c.resolve(&*r, req("acme", Some("orders"))).await.unwrap();
    let again = c.resolve(&*r, req("acme", Some("orders"))).await.unwrap();
    assert!(Arc::ptr_eq(&first, &again));
    assert_eq!(r.calls(), 1);
}

#[test]
fn the_resolve_future_is_send() {
    fn send<T: Send>(_: &T) {}
    let (c, _) = cache(1);
    let r = FakeResolver::new();
    let f = c.resolve(&r, req("acme", None));
    send(&f);
}

#[tokio::test(start_paused = true)]
async fn every_counter_counts_what_it_names() {
    let (c, clock) = cache(1);
    let r = Arc::new(FakeResolver::new());
    assert_eq!(c.stats(), crate::CacheStats::default());
    assert!(matches!(
        c.lookup(ns("orders"), &hdrs("slow-5-acme", "1")),
        Lookup::Miss
    ));
    for t in storm(&c, &r, "slow-5-acme", 4) {
        t.await.unwrap().unwrap();
    }
    let _ = c.lookup(ns("orders"), &hdrs("slow-5-acme", "1"));
    clock.advance(Duration::from_mins(1));
    c.set_resolver_down(true); // a stale fingerprint serves only in an outage
    let _ = c.lookup(ns("orders"), &hdrs("slow-5-acme", "1"));
    c.resolve(&*r, req("refuse-x", Some("orders")))
        .await
        .unwrap_err();
    let _ = c.lookup(ns("orders"), &hdrs("refuse-x", "1"));
    // Capacity 1 is one slot per shard; fill until a live entry goes.
    let mut i = 0;
    while c.stats().evictions == 0 {
        c.resolve(&*r, req(&format!("t{i}"), Some("orders")))
            .await
            .unwrap();
        i += 1;
    }
    let s = c.stats();
    assert_eq!((s.hits, s.stale_hits, s.misses), (1, 1, 1));
    assert_eq!((s.negative_hits, s.joins, s.refresh_errors), (1, 3, 0));
    assert!(s.evictions >= 1);
}
