//! P06-AC8: a hit allocates nothing. Its own test binary with one test, so
//! little else runs while it counts. `stats_alloc` counts every thread, so
//! each measurement takes the quietest of five rounds (see `quietest`).

use std::alloc::System;
use std::sync::Arc;
use std::time::Duration;

use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};
use tpx_cache::{Cache, CacheConfig, Lookup};
use tpx_core::{
    FakeClock, Header, LogicalNamespace, LogicalNamespaceRef, ResolveRequest, Route, SecretBytes,
};
use tpx_testkit::resolver::prefix_plan;

#[global_allocator]
static GLOBAL: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

/// P06-AC8: zero heap allocations for a fresh hit and for a stale one.
#[test]
fn p06_ac8_a_hit_allocates_nothing() {
    let clock = Arc::new(FakeClock::new());
    let cache = Cache::new(CacheConfig::default(), clock.clone());
    let headers = vec![
        Header {
            name: "x-tenant".into(),
            value: SecretBytes::from(&b"acme"[..]),
        },
        Header {
            name: "authorization".into(),
            value: SecretBytes::from(&b"Bearer abc.def.ghi"[..]),
        },
    ];
    let req = ResolveRequest {
        headers: headers.clone(),
        logical_namespace: Some(LogicalNamespace::parse("orders").unwrap()),
        route: Route::Query,
        request_id: None,
    };
    let mut answer = prefix_plan(&req).outcome.unwrap();
    // The grant goes stale at 60 s while the fingerprint stays good.
    answer.fingerprint_ttl = Duration::from_mins(5);
    cache.insert(
        req.route,
        &req.headers,
        req.logical_namespace.clone(),
        answer,
    );
    let ns = Some(LogicalNamespaceRef::parse("orders").unwrap());
    assert!(matches!(
        cache.lookup(Route::Query, ns, &headers),
        Lookup::Fresh(_)
    ));

    // Positive control: the counter sees an allocation.
    let control = Region::new(GLOBAL);
    drop(std::hint::black_box(Box::new(7_u64)));
    assert!(control.change().allocations >= 1);

    let fresh = quietest(|| {
        let hit = cache.lookup(Route::Query, ns, headers.as_slice());
        assert!(matches!(hit, Lookup::Fresh(_)));
    });
    assert_eq!(fresh, 0, "allocations in 1,000 fresh hits");

    clock.advance(Duration::from_mins(1));
    let stale = quietest(|| {
        let hit = cache.lookup(Route::Query, ns, headers.as_slice());
        assert!(matches!(hit, Lookup::Stale { .. }));
    });
    assert_eq!(stale, 0, "allocations in 1,000 stale hits");
}

/// Allocations and reallocations during 1,000 calls of `f`, the fewest of
/// five rounds. `stats_alloc` counts every thread, and the test harness's
/// own threads allocate now and then (CI saw 4 in one round); a hit that
/// allocated would add at least 1,000 to every round, so the fewest is
/// still a proof.
fn quietest(mut f: impl FnMut()) -> usize {
    (0..5)
        .map(|_| {
            let region = Region::new(GLOBAL);
            for _ in 0..1_000 {
                f();
            }
            let used = region.change();
            used.allocations + used.reallocations
        })
        .min()
        .unwrap_or(usize::MAX)
}
