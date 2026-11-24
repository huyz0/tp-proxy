//! The filter's hit path for the instruction bench: a brain over a warm
//! cache, driven through `NullActions` so the count is the filter's own.

use std::collections::HashMap;
use std::sync::Arc;

use tpx_cache::Cache;
use tpx_core::{FakeClock, SecretString};
use tpx_filter::fake::FakeSpawner;
use tpx_filter::null::NullActions;
use tpx_filter::{Brain, FilterConfig, HeadersStatus};
use tpx_testkit::FakeResolver;

/// A query as a client sends it: the same headers the cache cases use.
pub(crate) const HEADERS: &[(&str, &str)] = &[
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

/// A brain whose cache is `cache`, holding a key for the grant's `tpuf` ref.
pub(crate) fn brain(cache: Cache) -> Arc<Brain<FakeResolver>> {
    let key = SecretString::from("tpuf-upstream-key".to_owned());
    let settings = FilterConfig::default().settings(HashMap::from([("tpuf".to_owned(), key)]));
    Brain::new(
        cache,
        Arc::new(FakeResolver::new()),
        Arc::new(FakeSpawner::new()),
        Arc::new(FakeClock::new()),
        settings,
    )
}

/// One hit, request headers to routed. Exits if it is not a hit, so a
/// broken fixture cannot record a cheap number.
pub(crate) fn query_hit(brain: &Arc<Brain<FakeResolver>>) {
    let mut a = NullActions::new(std::hint::black_box(HEADERS));
    let mut f = brain.filter();
    if f.on_request_headers(&mut a, false) != HeadersStatus::Continue || a.replied.is_some() {
        std::process::exit(4);
    }
    std::hint::black_box((f, a));
}

/// The fixture alone, to subtract from [`query_hit`].
pub(crate) fn fixture(brain: &Arc<Brain<FakeResolver>>) {
    let a = NullActions::new(std::hint::black_box(HEADERS));
    std::hint::black_box((brain.filter(), a));
}
