//! The filter's hit paths for the instruction bench, a query and a write:
//! a brain over a warm cache, driven through `NullActions` so the count is
//! the filter's own.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

use tpx_cache::{Cache, CacheConfig};
use tpx_core::{
    Credential, FakeClock, Grant, Header, KeyHeaders, Kms, KmsProvider, LogicalNamespace,
    Permissions, PhysicalNamespace, Region, Resolved, Route, SecretBytes, SecretString, TenantId,
};
use tpx_filter::fake::FakeSpawner;
use tpx_filter::null::NullActions;
use tpx_filter::{BodyStatus, Brain, FilterConfig, HeadersStatus};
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

/// A write's request headers for `tenant`.
fn write_headers(tenant: &str) -> [(&str, &str); 6] {
    [
        (":method", "POST"),
        (":path", "/v2/namespaces/orders"),
        (":authority", "tpuf.internal"),
        ("content-type", "application/json"),
        ("x-request-id", "5b1f0c2e-8d3a-4e5f-9a7b-0c1d2e3f4a5b"),
        ("x-tenant", tenant),
    ]
}

/// The key P08 injects, at its realistic size.
const KEY: &str = "arn:aws:kms:us-east-1:123456789012:key/1234abcd-12ab-34cd-56ef-1234567890ab";

/// A brain whose cache holds `orders` for `acme`, whose grant has a key and
/// context, and for `plain`, whose grant has none.
pub(crate) fn write_brain() -> Option<Arc<Brain<FakeResolver>>> {
    let cache = Cache::new(CacheConfig::default(), Arc::new(FakeClock::new()));
    for (tenant, kms) in [
        (
            "acme",
            Some(
                Kms::new(
                    KmsProvider::Aws,
                    KEY.to_owned(),
                    BTreeMap::from([("tenant".to_owned(), "acme".to_owned())]),
                )
                .ok()?,
            ),
        ),
        ("plain", None),
    ] {
        let resolved = Resolved {
            tenant: TenantId::parse(tenant).ok()?,
            key_headers: KeyHeaders::new(["x-tenant"]).ok()?,
            fingerprint_ttl: Duration::from_mins(1),
            grant: Grant {
                physical_namespace: Some(
                    PhysicalNamespace::parse(&format!("t_{tenant}__orders")).ok()?,
                ),
                list_prefix: None,
                region: Region::parse("local").ok()?,
                upstream: Credential::SecretRef("tpuf".to_owned()),
                kms,
                permissions: Permissions::ALL,
                ttl: Duration::from_mins(1),
            },
        };
        let key = [Header {
            name: "x-tenant".into(),
            value: SecretBytes::from(tenant.as_bytes()),
        }];
        // Reads and writes are answered apart (ADR 0033).
        for route in [Route::Query, Route::Write] {
            cache.insert(
                route,
                &key,
                Some(LogicalNamespace::parse("orders").ok()?),
                resolved.clone(),
            );
        }
    }
    Some(brain(cache))
}

/// A whole write in one body event: headers on a hit, then the body scanned,
/// the member inserted when the grant has a key. Exits unless it continues
/// unreplied, and unless the body was replaced exactly when a key went in.
pub(crate) fn write(brain: &Arc<Brain<FakeResolver>>, tenant: &str, body: &[u8]) {
    let mut a = NullActions::new(std::hint::black_box(&write_headers(tenant))).with_body(body);
    let mut f = brain.filter();
    if f.on_request_headers(&mut a, false) != HeadersStatus::Continue
        || f.on_request_body(&mut a, true) != BodyStatus::Continue
        || a.replied.is_some()
        || a.replaced.is_some() != (tenant == "acme")
    {
        std::process::exit(4);
    }
    std::hint::black_box((f, a));
}

/// The write fixture alone, to subtract from [`write`].
pub(crate) fn write_fixture(brain: &Arc<Brain<FakeResolver>>, body: &[u8]) {
    let a = NullActions::new(std::hint::black_box(&write_headers("acme"))).with_body(body);
    std::hint::black_box((brain.filter(), a));
}
