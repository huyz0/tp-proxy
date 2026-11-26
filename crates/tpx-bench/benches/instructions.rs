//! Instruction-count cases for the request-side hot path, run under
//! valgrind by `cargo xtask bench`.
//!
//! `instructions <case> <iterations>` runs one case that many times. xtask
//! runs each case at 0 and at N iterations and divides the difference by N,
//! so process start-up cancels out. `instructions --list` prints the cases.
//! Any other invocation (such as `cargo bench`) runs each case once.

// In a subdirectory so Cargo does not build it as a bench of its own.
#[path = "support/filter_hit.rs"]
mod filter_hit;

use std::cell::RefCell;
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
use tpx_json::{NoSources, Rules, Scanner};
use tpx_route::{classify, rewrite_list_path, rewrite_path};

struct Inputs {
    /// A filter brain over [`Inputs::cache`].
    brain: Arc<tpx_filter::Brain<tpx_testkit::FakeResolver>>,
    /// A filter brain holding a write grant with a key and one without.
    writes: Arc<tpx_filter::Brain<tpx_testkit::FakeResolver>>,
    physical: PhysicalNamespace,
    prefix: ListPrefix,
    cache: Cache,
    /// Request headers as the filter would see them: the tenant header the
    /// resolver keys on, a bearer token and a per-request id.
    headers: Vec<Header>,
    rules: Arc<Rules>,
    /// A scanner inside `upsert_rows`, fed [`Inputs::vectors`] or
    /// [`Inputs::text`] one KiB at a time: the steady state of a large write.
    rows: RefCell<Scanner>,
    vectors: Vec<u8>,
    text: Vec<u8>,
    /// A whole 1 KiB write body.
    body: Vec<u8>,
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
    cache.insert(Route::Query, headers, Some(ns), resolved);
    Some(cache)
}

/// The encryption member P08 will insert, at its realistic size.
const ENCRYPTION: &[u8] = br#""encryption":{"mode":"customer-managed","key_name":"arn:aws:kms:us-east-1:123456789012:key/1234abcd-12ab-34cd-56ef-1234567890ab"}"#;

/// Rows of `row(i)` separated by commas, padded with spaces to exactly 1 KiB
/// and ending in a comma, so a scanner fed it repeatedly stays in the array.
fn kib_of_rows(row: impl Fn(usize) -> String) -> Vec<u8> {
    let mut out = String::new();
    for i in 0.. {
        let r = row(i);
        if out.len() + r.len() + 1 > 1024 {
            break;
        }
        out.push_str(&r);
        out.push(',');
    }
    out.insert_str(out.len() - 1, &" ".repeat(1024 - out.len()));
    out.into_bytes()
}

fn vector_row(i: usize) -> String {
    let v: Vec<String> = (0..24)
        .map(|j| {
            let milli = u16::try_from((i * 31 + j * 7) % 1000).unwrap_or(0);
            format!("{:.6}", f64::from(milli) / 1000.0 - 0.5)
        })
        .collect();
    format!(r#"{{"id":{i},"vector":[{}]}}"#, v.join(","))
}

fn text_row(i: usize) -> String {
    format!(
        r#"{{"id":"doc-{i}","title":"Quarterly report {i}","body":"The \"north\" region grew; see table {i} [draft]."}}"#
    )
}

fn feed_rows(i: &Inputs, chunk: &[u8]) {
    let mut s = i.rows.borrow_mut();
    match s.feed(black_box(chunk)) {
        Ok(o) => {
            black_box(o.bytes().len());
        }
        // Errors stick, so carrying on would measure the error path.
        Err(_) => std::process::exit(3),
    }
}

/// A copy body whose source the bench maps.
const COPY_BODY: &[u8] =
    br#"{"copy_from_namespace":{"source_namespace":"orders","source_api_key":"k"}}"#;

fn whole_body(i: &Inputs, insert: Option<&[u8]>) {
    let mut s = Scanner::with(Arc::clone(&i.rules), insert.map(Into::into), NoSources);
    let n = s.feed(black_box(&i.body)).map(|o| o.bytes().len()).ok();
    black_box((n, s.finish().is_ok()));
}

/// Whether the bench bodies are what the scanner accepts, so no case
/// measures an error path.
fn valid(rules: &Arc<Rules>, body: &[u8], kibs: &[&[u8]]) -> bool {
    let mut whole = Scanner::new(Arc::clone(rules));
    let mut copy = Scanner::with(Arc::clone(rules), None, acme);
    let whole_ok = whole.feed(body).is_ok() && whole.finish().is_ok();
    let copy_ok = copy.feed(COPY_BODY).is_ok() && copy.finish().is_ok();
    whole_ok
        && copy_ok
        && kibs.iter().all(|kib| {
            let mut rows = Scanner::new(Arc::clone(rules));
            rows.feed(b"{\"upsert_rows\":[").is_ok()
                && rows.feed(kib).is_ok()
                && rows.feed(kib).is_ok()
                && rows.feed(&kib[..kib.len() - 1]).is_ok()
                && rows.feed(b"]}").is_ok()
                && rows.finish().is_ok()
        })
}

fn acme(_: &str, l: LogicalNamespaceRef<'_>) -> Option<PhysicalNamespace> {
    PhysicalNamespace::parse(&format!("t_acme__{}", l.as_str())).ok()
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
        let hit = i
            .cache
            .lookup(Route::Query, ns, black_box(i.headers.as_slice()));
        assert!(matches!(hit, Lookup::Fresh(_)));
        black_box(hit);
    }),
    ("cache_miss", |i| {
        let ns = LogicalNamespaceRef::parse(black_box("users")).ok();
        let miss = i
            .cache
            .lookup(Route::Query, ns, black_box(i.headers.as_slice()));
        assert!(matches!(miss, Lookup::Miss));
        black_box(miss);
    }),
    // P07's whole hit on the worker: copy the headers, classify, look up,
    // rewrite, set the credential, record. Less `filter_fixture`, the
    // filter's own cost.
    ("filter_query_hit", |i| filter_hit::query_hit(&i.brain)),
    ("filter_fixture", |i| filter_hit::fixture(&i.brain)),
    // P08's 1 KiB write on a hit, headers to the body forwarded, with the
    // key inserted and without; less `filter_write_fixture`.
    ("filter_write_1kib_cmek", |i| {
        filter_hit::write(&i.writes, "acme", &i.body);
    }),
    ("filter_write_1kib", |i| {
        filter_hit::write(&i.writes, "plain", &i.body);
    }),
    ("filter_write_fixture", |i| {
        filter_hit::write_fixture(&i.writes, &i.body);
    }),
    ("rewrite_list", |i| {
        black_box(rewrite_list_path(
            black_box("/v1/namespaces?page_size=10&prefix=foo&cursor=c"),
            black_box(&i.prefix),
        ));
    }),
    ("scan_vectors_per_kib", |i| feed_rows(i, &i.vectors)),
    ("scan_text_per_kib", |i| feed_rows(i, &i.text)),
    ("scan_body_1kib", |i| whole_body(i, None)),
    ("scan_body_1kib_insert", |i| whole_body(i, Some(ENCRYPTION))),
    ("scan_copy_rewrite", |i| {
        let mut s = Scanner::with(Arc::clone(&i.rules), None, acme);
        let n = s.feed(black_box(COPY_BODY)).map(|o| o.bytes().len()).ok();
        black_box((n, s.finish().is_ok()));
    }),
];

struct ScanInputs {
    rules: Arc<Rules>,
    rows: Scanner,
    vectors: Vec<u8>,
    text: Vec<u8>,
    body: Vec<u8>,
}

/// The scanner cases' inputs, or `None` if the scanner refuses any of them.
fn scan_inputs() -> Option<ScanInputs> {
    let rules = Arc::new(Rules::turbopuffer_write());
    let mut rows = Scanner::new(Arc::clone(&rules));
    rows.feed(b"{\"upsert_rows\":[").ok()?;
    let vectors = kib_of_rows(vector_row);
    let mut body = b"{\"upsert_rows\":[".to_vec();
    body.extend_from_slice(&vectors[..vectors.len() - 1]);
    body.extend_from_slice(b"]}");
    let text = kib_of_rows(text_row);
    valid(&rules, &body, &[&vectors, &text]).then_some(ScanInputs {
        rules,
        rows,
        vectors,
        text,
        body,
    })
}

/// Every case's inputs, or `None` if any fixture fails to build.
fn inputs() -> Option<Inputs> {
    let (Ok(physical), Ok(prefix)) = (
        PhysicalNamespace::parse("t_acme__orders"),
        ListPrefix::parse("t_acme__"),
    ) else {
        return None;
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
    let cache = warm_cache(&physical, &headers)?;
    let Some(scan) = scan_inputs() else {
        eprintln!("instructions: the scanner refused a bench body");
        return None;
    };
    let writes = filter_hit::write_brain()?;
    Some(Inputs {
        brain: filter_hit::brain(cache.clone()),
        writes,
        physical,
        prefix,
        cache,
        headers,
        rules: scan.rules,
        rows: RefCell::new(scan.rows),
        text: scan.text,
        vectors: scan.vectors,
        body: scan.body,
    })
}

fn main() -> ExitCode {
    let Some(inputs) = inputs() else {
        return ExitCode::FAILURE;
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
