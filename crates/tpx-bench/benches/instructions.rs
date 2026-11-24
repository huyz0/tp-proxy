//! Instruction-count cases for the request-side hot path, run under
//! valgrind by `cargo xtask bench`.
//!
//! `instructions <case> <iterations>` runs one case that many times. xtask
//! runs each case at 0 and at N iterations and divides the difference by N,
//! so process start-up cancels out. `instructions --list` prints the cases.
//! Any other invocation (such as `cargo bench`) runs each case once.

use std::hint::black_box;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use tpx_cache::{Cache, CacheConfig, Lookup};
use tpx_core::{
    Credential, FakeClock, Grant, Header, KeyHeaders, ListPrefix, LogicalNamespace,
    LogicalNamespaceRef, Permissions, PhysicalNamespace, Region, Resolved, Route, SecretBytes,
    TenantId,
};
use tpx_route::{classify, rewrite_list_path, rewrite_path};

struct Inputs {
    physical: PhysicalNamespace,
    prefix: ListPrefix,
    cache: Cache,
    /// Request headers as the filter would see them: the tenant header the
    /// resolver keys on, a bearer token and a per-request id.
    headers: Vec<Header>,
}

fn header(name: &str, value: &str) -> Header {
    Header {
        name: name.into(),
        value: SecretBytes::from(value.as_bytes()),
    }
}

/// A cache holding one tenant's grant for `orders`, keyed on `x-tenant`.
fn warm_cache(physical: &PhysicalNamespace, headers: &[Header]) -> Option<Cache> {
    let cache = Cache::new(CacheConfig::default(), Arc::new(FakeClock::new()));
    let resolved = Resolved {
        tenant: TenantId::parse("acme").ok()?,
        key_headers: KeyHeaders::new(["x-tenant"]).ok()?,
        fingerprint_ttl: Duration::from_mins(1),
        grant: Grant {
            physical_namespace: Some(physical.clone()),
            list_prefix: Some(ListPrefix::parse("t_acme__").ok()?),
            region: Region::parse("local").ok()?,
            upstream: Credential::SecretRef("tpuf".to_owned()),
            kms: None,
            permissions: Permissions::ALL,
            ttl: Duration::from_mins(1),
        },
    };
    let ns = LogicalNamespace::parse("orders").ok()?;
    cache.insert(headers, Some(ns), resolved);
    Some(cache)
}

type Case = (&'static str, fn(&Inputs));

const CASES: &[Case] = &[
    ("classify_query", |_| {
        black_box(classify(
            black_box("POST"),
            black_box("/v2/namespaces/orders/query"),
        ));
    }),
    ("classify_poll_operation", |_| {
        black_box(classify(
            black_box("GET"),
            black_box("/v1/namespaces/orders/operations/tpuf-abc123"),
        ));
    }),
    ("classify_list", |_| {
        black_box(classify(
            black_box("GET"),
            black_box("/v1/namespaces?prefix=a"),
        ));
    }),
    ("classify_unknown", |_| {
        black_box(classify(
            black_box("GET"),
            black_box("/v1/namespaces/orders/export"),
        ));
    }),
    ("rewrite_query", |i| {
        black_box(rewrite_path(
            black_box(Route::Query),
            black_box("/v2/namespaces/orders/query?x=1"),
            black_box(&i.physical),
        ));
    }),
    // The hit path P07 runs on the worker: digest the key headers, find
    // the fingerprint, find the grant.
    ("cache_hit", |i| {
        let ns = LogicalNamespaceRef::parse(black_box("orders")).ok();
        let hit = i.cache.lookup(ns, black_box(i.headers.as_slice()));
        assert!(matches!(hit, Lookup::Fresh(_)));
        black_box(hit);
    }),
    ("cache_miss", |i| {
        let ns = LogicalNamespaceRef::parse(black_box("users")).ok();
        let miss = i.cache.lookup(ns, black_box(i.headers.as_slice()));
        assert!(matches!(miss, Lookup::Miss));
        black_box(miss);
    }),
    ("rewrite_list", |i| {
        black_box(rewrite_list_path(
            black_box("/v1/namespaces?page_size=10&prefix=foo&cursor=c"),
            black_box(&i.prefix),
        ));
    }),
];

fn main() -> ExitCode {
    let (Ok(physical), Ok(prefix)) = (
        PhysicalNamespace::parse("t_acme__orders"),
        ListPrefix::parse("t_acme__"),
    ) else {
        return ExitCode::FAILURE;
    };
    let headers = vec![
        header(":authority", "tpuf.internal"),
        header(
            "authorization",
            "Bearer eyJhbGciOiJFUzI1NiJ9.payload.signature",
        ),
        header("x-request-id", "5b1f0c2e-8d3a-4e5f-9a7b-0c1d2e3f4a5b"),
        header("x-tenant", "acme"),
    ];
    let Some(cache) = warm_cache(&physical, &headers) else {
        return ExitCode::FAILURE;
    };
    let inputs = Inputs {
        physical,
        prefix,
        cache,
        headers,
    };
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [flag] if flag == "--list" => {
            for (name, _) in CASES {
                println!("{name}");
            }
            ExitCode::SUCCESS
        }
        [case, n] => {
            let (Some((_, f)), Ok(n)) = (CASES.iter().find(|(c, _)| c == case), n.parse::<u64>())
            else {
                eprintln!("usage: instructions <case> <iterations> | --list");
                return ExitCode::from(2);
            };
            for _ in 0..n {
                f(&inputs);
            }
            ExitCode::SUCCESS
        }
        _ => {
            for (_, f) in CASES {
                f(&inputs);
            }
            ExitCode::SUCCESS
        }
    }
}
