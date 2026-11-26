//! What a write allocates in the filter on a cache hit: request headers to
//! the body forwarded, with the tenant's key inserted and without. Its own
//! test binary, so little else runs while it counts. `stats_alloc` counts
//! every thread, so each count is the quietest of five rounds of 1,000
//! writes, which also leaves the worker's free lists warm.

use std::alloc::System;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

use stats_alloc::{INSTRUMENTED_SYSTEM, Region, StatsAlloc};
use tpx_cache::{Cache, CacheConfig};
use tpx_core::{
    Credential, FakeClock, Grant, Header, KeyHeaders, Kms, KmsProvider, LogicalNamespace,
    Permissions, PhysicalNamespace, Region as TpRegion, Resolved, Route, SecretBytes, SecretString,
    TenantId,
};
use tpx_filter::fake::FakeSpawner;
use tpx_filter::null::NullActions;
use tpx_filter::{BodyStatus, Brain, FilterConfig, HeadersStatus};
use tpx_testkit::FakeResolver;

#[global_allocator]
static GLOBAL: &StatsAlloc<System> = &INSTRUMENTED_SYSTEM;

/// The budget: `WRITE_HIT_ALLOCATIONS` in `xtask/src/budgets.rs`, which a
/// test there holds equal to this.
const WRITE_HIT_ALLOCATIONS: usize = 1;

const KEY: &str = "arn:aws:kms:us-east-1:123456789012:key/1234abcd-12ab-34cd-56ef-1234567890ab";

fn headers(tenant: &str) -> [(&str, &str); 6] {
    [
        (":method", "POST"),
        (":path", "/v2/namespaces/orders"),
        (":authority", "tpuf.internal"),
        ("content-type", "application/json"),
        ("x-request-id", "5b1f0c2e-8d3a-4e5f-9a7b-0c1d2e3f4a5b"),
        ("x-tenant", tenant),
    ]
}

/// CMEK tenants `k0` to `k99`, each with its own key, for writes that
/// rotate through more tenants than one worker keeps members for.
const ROTATING: usize = 100;

/// A brain over a warm cache: `acme`'s grant has a key and context,
/// `plain`'s has none, and each of the rotating tenants has its own key.
fn brain() -> Option<Arc<Brain<FakeResolver>>> {
    let cache = Cache::new(CacheConfig::default(), Arc::new(FakeClock::new()));
    let kms = |key: String, tenant: &str| {
        Kms::new(
            KmsProvider::Aws,
            key,
            BTreeMap::from([("tenant".to_owned(), tenant.to_owned())]),
        )
        .ok()
    };
    let mut tenants = vec![
        ("acme".to_owned(), Some(kms(KEY.to_owned(), "acme")?)),
        ("plain".to_owned(), None),
    ];
    for i in 0..ROTATING {
        let t = format!("k{i}");
        tenants.push((t.clone(), Some(kms(format!("{KEY}-{i}"), &t)?)));
    }
    for (tenant, kms) in tenants {
        let tenant = tenant.as_str();
        let resolved = Resolved {
            tenant: TenantId::parse(tenant).ok()?,
            key_headers: KeyHeaders::new(["x-tenant"]).ok()?,
            fingerprint_ttl: Duration::from_mins(1),
            grant: Grant {
                physical_namespace: Some(
                    PhysicalNamespace::parse(&format!("t_{tenant}__orders")).ok()?,
                ),
                list_prefix: None,
                region: TpRegion::parse("local").ok()?,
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
        cache.insert(
            Route::Write,
            &key,
            Some(LogicalNamespace::parse("orders").ok()?),
            resolved,
        );
    }
    let key = SecretString::from("tpuf-upstream-key".to_owned());
    let settings = FilterConfig::default().settings(HashMap::from([("tpuf".to_owned(), key)]));
    Some(Brain::new(
        cache,
        Arc::new(FakeResolver::new()),
        Arc::new(FakeSpawner::new()),
        Arc::new(FakeClock::new()),
        settings,
    ))
}

/// About 1 KiB of rows, the bench's write.
fn body() -> Vec<u8> {
    let mut b = b"{\"upsert_rows\":[".to_vec();
    for i in 0..8 {
        if i > 0 {
            b.push(b',');
        }
        b.extend_from_slice(
            format!(
                r#"{{"id":"doc-{i}","vector":[0.12,-0.5,0.33,0.9],"title":"Quarterly report {i}"}}"#
            )
            .as_bytes(),
        );
    }
    b.extend_from_slice(b"]}");
    b
}

/// 1,000 writes, the headers then the body in `parts` events, stream `i`
/// for `tenants[i % len]`. Checks that a CMEK tenant's first event was
/// rewritten and nothing else was, so a count cannot drop because the
/// insert stopped.
fn count(brain: &Arc<Brain<FakeResolver>>, tenants: &[&str], parts: usize) -> Option<usize> {
    let body = body();
    let step = body.len().div_ceil(parts);
    (0..5)
        .map(|_| {
            let mut streams: Vec<(bool, Vec<NullActions>)> = (0..1_000)
                .map(|i| {
                    let t = tenants[i % tenants.len()];
                    let events = body
                        .chunks(step)
                        .map(|c| NullActions::new(&headers(t)).with_body(c))
                        .collect();
                    (t != "plain", events)
                })
                .collect();
            let region = Region::new(GLOBAL);
            for (_, events) in &mut streams {
                let mut f = brain.filter();
                let n = events.len();
                assert_eq!(
                    f.on_request_headers(&mut events[0], false),
                    HeadersStatus::Continue
                );
                for (i, a) in events.iter_mut().enumerate() {
                    assert_eq!(f.on_request_body(a, i + 1 == n), BodyStatus::Continue);
                    assert_eq!(a.replied, None);
                }
            }
            let used = region.change();
            for (cmek, events) in &streams {
                for (i, a) in events.iter().enumerate() {
                    let grew = a.replaced.is_some_and(|n| n > a.body.len());
                    assert_eq!(a.replaced.is_some(), *cmek && i == 0);
                    assert_eq!(grew, *cmek && i == 0, "the member went in");
                }
            }
            used.allocations + used.reallocations
        })
        .min()
}

/// A write on a hit, whole or in eight events, with the key inserted
/// (`acme`) and without (`plain`), allocates within the budget.
#[test]
fn a_write_hit_allocates_within_its_budget() {
    // Positive control: the counter sees an allocation.
    let control = Region::new(GLOBAL);
    drop(std::hint::black_box(Box::new(7_u64)));
    assert!(control.change().allocations >= 1);

    let brain = brain().unwrap();
    for (tenant, parts) in [("acme", 1), ("plain", 1), ("acme", 8), ("plain", 8)] {
        let total = count(&brain, &[tenant], parts).unwrap();
        eprintln!("write {tenant} in {parts} events: {total} allocations in 1,000 writes");
        assert!(
            total <= WRITE_HIT_ALLOCATIONS * 1_000,
            "{tenant} in {parts}: {total} allocations in 1,000 writes, budget {WRITE_HIT_ALLOCATIONS} each"
        );
    }
    // 48 CMEK tenants in rotation on one worker: each keeps its member.
    let names: Vec<String> = (0..ROTATING).map(|i| format!("k{i}")).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let total = count(&brain, &names[..48], 1).unwrap();
    eprintln!("write over 48 CMEK tenants: {total} allocations in 1,000 writes");
    assert!(total <= WRITE_HIT_ALLOCATIONS * 1_000);
    // Past what a worker keeps, each write builds its member again.
    let past = count(&brain, &names, 1).unwrap();
    eprintln!("write over {ROTATING} CMEK tenants: {past} allocations in 1,000 writes");
}
