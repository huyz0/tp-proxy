//! A new tenant every second for an hour: once the oldest have died, the
//! cache's heap stays where it is. Its own binary, for its own allocator.

use std::sync::Arc;
use std::time::Duration;

use std::alloc::System;

use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};
use tpx_cache::{Cache, CacheConfig};
use tpx_core::{FakeClock, Header, LogicalNamespace, ResolveRequest, Route, SecretBytes};
use tpx_testkit::resolver::prefix_plan;

#[global_allocator]
static GLOBAL: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

// Helpers outside a test body may unwrap: a failure is a failed test.
#[allow(clippy::unwrap_used)]
fn arrive(cache: &Cache, i: u64) {
    let headers = vec![Header {
        name: "x-tenant".into(),
        value: SecretBytes::from(format!("region-b-probe-{i}").as_bytes()),
    }];
    let req = ResolveRequest {
        headers,
        logical_namespace: Some(LogicalNamespace::parse("o").unwrap()),
        route: Route::Query,
        request_id: None,
    };
    let answer = prefix_plan(&req).outcome.unwrap();
    cache.insert(
        req.route,
        &req.headers,
        req.logical_namespace.clone(),
        answer,
    );
}

#[test]
fn a_new_tenant_a_second_for_an_hour_holds_steady() {
    let clock = Arc::new(FakeClock::new());
    let cache = Cache::new(CacheConfig::default(), clock.clone());
    let region = Region::new(GLOBAL);
    let mut held = Vec::new();
    for i in 0..3_600 {
        arrive(&cache, i);
        clock.advance(Duration::from_secs(1));
        if i % 600 == 599 {
            let c = region.change();
            let held_now = i64::try_from(c.bytes_allocated).unwrap()
                - i64::try_from(c.bytes_deallocated).unwrap();
            held.push(held_now);
        }
    }
    // Tenants live 6 minutes (a 60 s grant, then the 5-minute stale
    // window), so by minute 10 the cache holds its steady state. Each shard
    // sweeps its dead slots when it grows past its live ones, so what it
    // holds is a sawtooth, and one sample can land at a trough: the end is
    // compared with the highest sample of the first half hour, not with
    // one sample. A cache that kept growing would still pass that peak.
    let steady = held[..3].iter().copied().max().unwrap();
    let last = held[held.len() - 1];
    assert!(
        (last - steady) * 100 < steady * 15,
        "net bytes held every 10 min: {held:?}"
    );
}
