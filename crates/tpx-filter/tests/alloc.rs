//! P07-AC8, allocations: what a cache hit allocates in the filter. Its own
//! test binary with one test, so little else runs while it counts.
//! `stats_alloc` counts every thread, so each measurement takes the quietest
//! of five rounds.

use std::alloc::System;
use std::collections::HashMap;
use std::sync::Arc;

use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};
use tpx_cache::{Cache, CacheConfig};
use tpx_core::{FakeClock, LogicalNamespace, ResolveRequest, Route, SecretString};
use tpx_filter::fake::FakeSpawner;
use tpx_filter::null::NullActions;
use tpx_filter::{Brain, FilterConfig, HeadersStatus};
use tpx_testkit::FakeResolver;
use tpx_testkit::resolver::{MOCK_SECRET_REF, prefix_plan};

#[global_allocator]
static GLOBAL: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

/// The budget: `QUERY_HIT_ALLOCATIONS` in `xtask/src/budgets.rs`, which a
/// test there holds equal to this.
const QUERY_HIT_ALLOCATIONS: usize = 0;

const HEADERS: &[(&str, &str)] = &[
    (":method", "POST"),
    (":path", "/v2/namespaces/orders/query"),
    (":authority", "tpuf.internal"),
    (
        "authorization",
        "Bearer eyJhbGciOiJFUzI1NiJ9.payload.signature",
    ),
    ("x-request-id", "5b1f0c2e-8d3a-4e5f-9a7b-0c1d2e3f4a5b"),
    ("x-tenant", "acme"),
];

/// P07-AC8: a hit's allocations, request headers to routed, are within the
/// recorded budget.
#[test]
fn p07_ac8_a_hit_allocates_within_its_budget() {
    let clock = Arc::new(FakeClock::new());
    let cache = Cache::new(CacheConfig::default(), clock.clone());
    let a = NullActions::new(HEADERS);
    let req = ResolveRequest {
        headers: tpx_filter::EnvoyActions::request_headers(&a).to_resolve_headers(),
        logical_namespace: Some(LogicalNamespace::parse("orders").unwrap()),
        route: Route::Query,
        request_id: None,
    };
    cache.insert(
        req.route,
        &req.headers,
        req.logical_namespace.clone(),
        prefix_plan(&req).outcome.unwrap(),
    );
    let key = SecretString::from("tpuf-upstream-key".to_owned());
    let settings =
        FilterConfig::default().settings(HashMap::from([(MOCK_SECRET_REF.to_owned(), key)]));
    let brain = Brain::new(
        cache,
        Arc::new(FakeResolver::new()),
        Arc::new(FakeSpawner::new()),
        clock,
        settings,
    );

    // Positive control: the counter sees an allocation.
    let control = Region::new(GLOBAL);
    drop(std::hint::black_box(Box::new(7_u64)));
    assert!(control.change().allocations >= 1);

    // The total over 1,000 hits, not a rounded per-hit figure: one extra
    // allocation per hit adds 1,000 and fails.
    let total = (0..5)
        .map(|_| {
            let mut streams: Vec<NullActions> =
                (0..1_000).map(|_| NullActions::new(HEADERS)).collect();
            let region = Region::new(GLOBAL);
            for a in &mut streams {
                let mut f = brain.filter();
                assert_eq!(f.on_request_headers(a, false), HeadersStatus::Continue);
                assert_eq!(a.replied, None);
            }
            let used = region.change();
            used.allocations + used.reallocations
        })
        .min()
        .unwrap();
    eprintln!("p07_ac8: {total} allocations in 1,000 hits");
    // `<=` against a budget of 0 is `==`, but stays right if it ever rises.
    #[allow(clippy::absurd_extreme_comparisons)]
    let within = total <= QUERY_HIT_ALLOCATIONS * 1_000;
    assert!(
        within,
        "{total} allocations in 1,000 hits, budget {QUERY_HIT_ALLOCATIONS} each"
    );
}
