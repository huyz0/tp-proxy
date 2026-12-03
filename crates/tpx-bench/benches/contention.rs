//! Cache hit cost when many threads hit the same tenant at once (P19, M7
//! of the review): each hit takes a few atomic read-modify-writes on
//! memory every worker shares for one tenant (the shard's lock, the
//! entry's `Arc`), so one hot tenant across many Envoy workers could
//! contend where a single worker never does. Since P19.4 a hit on
//! different tenants shares nothing.
//!
//! `cargo bench -p tpx-bench --bench contention` prints, for 1 to N
//! threads, the median nanoseconds per hit over several rounds, with every
//! thread on one tenant, with each thread on its own, and with a cache per
//! thread as the control. Recorded in
//! `docs/product/perf/contention.md`; not a gate, since wall-clock numbers
//! on a shared host are noise at the margin.

// A bench binary: a failed unwrap is a failed run, and wall-clock time is
// what it measures.
#![allow(clippy::unwrap_used, clippy::disallowed_methods)]

use std::hint::black_box;
use std::sync::{Arc, Barrier};
use std::time::{Duration, Instant};

use tpx_cache::{Cache, CacheConfig, Lookup};
use tpx_core::{
    Credential, FakeClock, Grant, Header, KeyHeaders, ListPrefix, LogicalNamespace,
    LogicalNamespaceRef, Permissions, PhysicalNamespace, Region, Resolved, Route, SecretBytes,
    TenantId,
};

const HITS_PER_THREAD: u32 = 2_000_000;
const ROUNDS: usize = 5;

fn headers(tenant: &str) -> Vec<Header> {
    [
        (":authority", "tpuf.internal"),
        (":method", "POST"),
        (":path", "/v2/namespaces/orders/query"),
        ("authorization", "Bearer client-token"),
        ("x-tenant", tenant),
    ]
    .iter()
    .map(|(n, v)| Header {
        name: (*n).into(),
        value: SecretBytes::from(v.as_bytes()),
    })
    .collect()
}

fn warm(cache: &Cache, tenant: &str) {
    let resolved = Resolved {
        tenant: TenantId::parse(tenant).unwrap(),
        key_headers: KeyHeaders::new(["x-tenant"]).unwrap(),
        fingerprint_ttl: Duration::from_mins(1),
        grant: Grant {
            physical_namespace: Some(
                PhysicalNamespace::parse(&format!("t_{tenant}__orders")).unwrap(),
            ),
            list_prefix: Some(ListPrefix::parse(&format!("t_{tenant}__")).unwrap()),
            region: Region::parse("local").unwrap(),
            upstream: Credential::SecretRef("tpuf".to_owned()),
            kms: None,
            permissions: Permissions::ALL,
            ttl: Duration::from_mins(1),
        },
    };
    let ns = LogicalNamespace::parse("orders").unwrap();
    cache.insert(Route::Query, &headers(tenant), Some(ns), resolved);
}

/// Nanoseconds per hit, the slowest thread's, with `threads` threads each
/// hitting the tenant `tenant_of(thread)` gives in the cache `cache_of`
/// gives it.
fn round(
    cache_of: &dyn Fn(usize) -> Arc<Cache>,
    threads: usize,
    tenant_of: fn(usize) -> String,
) -> f64 {
    let start = Arc::new(Barrier::new(threads));
    let handles: Vec<_> = (0..threads)
        .map(|t| {
            let (cache, start) = (cache_of(t), Arc::clone(&start));
            let h = headers(&tenant_of(t));
            std::thread::spawn(move || {
                start.wait();
                let began = Instant::now();
                for _ in 0..HITS_PER_THREAD {
                    let ns = LogicalNamespaceRef::parse(black_box("orders")).ok();
                    let hit = cache.lookup(Route::Query, ns, black_box(h.as_slice()));
                    assert!(matches!(hit, Lookup::Fresh(_)));
                    black_box(hit);
                }
                began.elapsed()
            })
        })
        .collect();
    let slowest = handles
        .into_iter()
        .map(|h| h.join().unwrap())
        .max()
        .unwrap();
    slowest.as_secs_f64() * 1e9 / f64::from(HITS_PER_THREAD)
}

fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

fn main() {
    let cpus = std::thread::available_parallelism().map_or(1, std::num::NonZero::get);
    let shared = Arc::new(Cache::new(
        CacheConfig::default(),
        Arc::new(FakeClock::new()),
    ));
    let mut own = Vec::new();
    for t in 0..cpus {
        warm(&shared, &format!("acme{t}"));
        // The control: a cache per thread, sharing nothing, so what the
        // host itself loses as threads are added shows.
        let c = Cache::new(CacheConfig::default(), Arc::new(FakeClock::new()));
        warm(&c, &format!("acme{t}"));
        own.push(Arc::new(c));
    }
    warm(&shared, "hot");
    let shared_of = |_: usize| Arc::clone(&shared);
    let own_of = |t: usize| Arc::clone(&own[t]);
    let rounds =
        |cache_of: &dyn Fn(usize) -> Arc<Cache>, threads, tenant_of: fn(usize) -> String| {
            median(
                (0..ROUNDS)
                    .map(|_| round(cache_of, threads, tenant_of))
                    .collect(),
            )
        };
    println!("threads  one tenant  own tenant  own cache (control), ns/hit");
    let mut threads = 1;
    while threads <= cpus {
        let one = rounds(&shared_of, threads, |_| "hot".into());
        let mine = rounds(&shared_of, threads, |t| format!("acme{t}"));
        let control = rounds(&own_of, threads, |t| format!("acme{t}"));
        println!("{threads:>7}  {one:>10.1}  {mine:>10.1}  {control:>19.1}");
        threads *= 2;
    }
}
