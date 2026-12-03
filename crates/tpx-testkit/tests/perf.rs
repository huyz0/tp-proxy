//! The `perf` Docker tier (P07): the worker is never blocked by a resolve,
//! responses stream, and the three-leg latency of a cache hit. Run by
//! `cargo xtask e2e perf`; the gate judges the recorded three-leg numbers
//! against the budgets in `xtask/src/budgets.rs`.

#![allow(clippy::disallowed_methods)]
// measuring real latency is the point

// Helpers outside test bodies may unwrap too: a failure is a failed test.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod stack;

use std::time::{Duration, Instant};

use serde_json::json;
use stack::{Backend, CLIENT_TOKEN, up, up_for_latency};

async fn query(
    http: &reqwest::Client,
    base: &str,
    ns: &str,
    tenant: Option<&str>,
) -> (u16, Duration) {
    let mut r = http
        .post(format!("{base}/v2/namespaces/{ns}/query"))
        .bearer_auth(CLIENT_TOKEN)
        .json(&json!({"rank_by": ["id", "asc"], "top_k": 1}));
    if let Some(t) = tenant {
        r = r.header("x-tenant", t);
    }
    let t = Instant::now();
    let resp = r.send().await.unwrap();
    let status = resp.status().as_u16();
    resp.bytes().await.unwrap();
    (status, t.elapsed())
}

/// A cached tenant queried back to back for `window`, on its own thread and
/// runtime so the test's cold tasks never delay it on the client side.
/// Sorted.
fn hot_loop(hot: reqwest::Client, base: String, window: Duration) -> Vec<Duration> {
    let mut hits = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            let started = Instant::now();
            let mut hits = Vec::new();
            while started.elapsed() < window {
                hits.push(query(&hot, &base, "o", Some("region-b-hot")).await.1);
            }
            hits
        })
    })
    .join()
    .unwrap();
    hits.sort_unstable();
    hits
}

/// 100 cold tenants arrive one a millisecond, each held 30 ms by the
/// resolver, so about 30 resolves are in flight at any moment while a cached
/// tenant queries back to back. ADR 0024 says why the 2 ms is judged against
/// a quiet run of the same loop: on a shared four-CPU host the round trip
/// through the Docker port proxy alone has a tail past 5 ms with nothing else
/// running, while a resolve that held the worker would add its 30 ms. Up to
/// three rounds, each with new tenants: a held worker fails every round,
/// while a burst of host noise rarely spans three.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "docker: cargo xtask e2e perf"]
async fn p07_ac6_a_slow_resolve_never_blocks_the_worker() {
    let s = up("ac6", false).await;
    let hot = reqwest::Client::new();
    for _ in 0..20 {
        query(&hot, &s.proxy, "o", Some("region-b-hot")).await;
    }
    // Open the cold client's connections first, so the run measures resolves
    // in flight rather than TCP handshakes through the Docker port proxy.
    let cold = reqwest::Client::new();
    let warm: Vec<_> = (0..100)
        .map(|_| {
            let (c, base) = (cold.clone(), s.proxy.clone());
            tokio::spawn(async move { query(&c, &base, "o", Some("region-b-hot")).await })
        })
        .collect();
    for w in warm {
        w.await.unwrap();
    }
    let mut failed = Vec::new();
    for round in 0..3 {
        match ac6_round(&s.proxy, &hot, &cold, round).await {
            Ok(()) => return,
            Err(e) => failed.push(e),
        }
    }
    panic!("every round failed:\n{}", failed.join("\n"));
}

/// One quiet loop, then one storm of 100 new tenants with the same loop.
async fn ac6_round(
    proxy: &str,
    hot: &reqwest::Client,
    cold: &reqwest::Client,
    round: usize,
) -> Result<(), String> {
    const WINDOW: Duration = Duration::from_millis(100);
    let (h, base) = (hot.clone(), proxy.to_owned());
    let quiet = tokio::task::spawn_blocking(move || hot_loop(h, base, WINDOW))
        .await
        .unwrap();
    let (base, c) = (proxy.to_owned(), cold.clone());
    let storm = tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_millis(1));
        let mut tasks = Vec::with_capacity(100);
        for i in 0..100 {
            tick.tick().await;
            let (c, base) = (c.clone(), base.clone());
            let tenant = format!("slow-30-region-b-r{round}n{i}");
            tasks.push(tokio::spawn(async move {
                query(&c, &base, "o", Some(&tenant)).await
            }));
        }
        tasks
    });
    let (h, base) = (hot.clone(), proxy.to_owned());
    let hits = tokio::task::spawn_blocking(move || hot_loop(h, base, WINDOW))
        .await
        .unwrap();
    let mut slowest_cold = Duration::ZERO;
    for t in storm.await.unwrap() {
        let (status, took) = t.await.unwrap();
        // The mock holds none of these namespaces: its 404 means routed.
        assert_eq!(status, 404, "a cold tenant was not routed");
        slowest_cold = slowest_cold.max(took);
    }
    judge_ac6(&quiet, &hits, slowest_cold)
}

fn judge_ac6(quiet: &[Duration], hits: &[Duration], slowest_cold: Duration) -> Result<(), String> {
    let worst = *hits.last().unwrap();
    let (q50, q90) = (percentile(quiet, 50), percentile(quiet, 90));
    let (h50, h90) = (percentile(hits, 50), percentile(hits, 90));
    let line = format!(
        "ac6: quiet {} hits p50 {q50} µs p90 {q90} µs; storm {} hits p50 {h50} µs \
         p90 {h90} µs worst {worst:?}; slowest cold {slowest_cold:?}",
        quiet.len(),
        hits.len()
    );
    eprintln!("{line}");
    assert!(
        slowest_cold >= Duration::from_millis(30),
        "the resolver did not wait"
    );
    let ok = hits.len() >= 20
        && h50 < q50 + 2000
        && h90 < q90 + 2000
        && worst < Duration::from_millis(15);
    if ok { Ok(()) } else { Err(line) }
}

#[tokio::test]
#[ignore = "docker: cargo xtask e2e perf"]
async fn p07_ac9_a_10_mib_response_streams_through_unbuffered() {
    let s = up("ac9", false).await;
    let blob = "x".repeat(1 << 20);
    let rows: Vec<_> = (0..10).map(|i| json!({"id": i, "blob": blob})).collect();
    s.direct_mock()
        .await
        .write("t_region-b-big__big", &json!({"upsert_rows": rows}))
        .await
        .unwrap()
        .ok()
        .unwrap();
    // Resolve the tenant first, so the measured request does not wait on
    // the resolver (`big` itself is still a miss: the namespace is keyed).
    query(&s.http, &s.proxy, "small", Some("region-b-big")).await;
    let baseline = s.envoy_allocated().await;
    let mut resp = s
        .http
        .post(format!("{}/v2/namespaces/big/query", s.proxy))
        .bearer_auth(CLIENT_TOKEN)
        .header("x-tenant", "region-b-big")
        .json(&json!({"rank_by": ["id", "asc"], "top_k": 10, "include_attributes": ["blob"]}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let mut got = resp.chunk().await.unwrap().map_or(0, |c| c.len());
    // The client stops reading: a filter that buffered would now hold the
    // whole body; a streaming one holds only Envoy's window.
    let mut peak = 0;
    for _ in 0..15 {
        peak = peak.max(s.envoy_allocated().await);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    while let Some(c) = resp.chunk().await.unwrap() {
        got += c.len();
    }
    let grew = peak.saturating_sub(baseline);
    eprintln!("ac9: {got} bytes; Envoy allocated grew {grew} bytes over {baseline}");
    assert!(got >= 10 << 20, "{got}");
    assert!(grew < 4 << 20, "Envoy grew {grew} bytes");
}

fn percentile(sorted: &[Duration], p: usize) -> u64 {
    let i = (sorted.len() * p / 100).min(sorted.len() - 1);
    u64::try_from(sorted[i].as_micros()).unwrap()
}

/// The three-leg method: direct to the mock, Envoy alone, Envoy with the
/// brain on a cache hit, interleaved on warm connections so each leg sees
/// the same host noise. A fourth leg, `miss`, is a new tenant every request,
/// so each one waits on the resolver (P19, M10 of the review): the gate
/// judges it against `CACHE_MISS_ADDED_P50_US`, the mock resolver's own
/// round trip counted against the budget. Writes `target/perf/three-leg.json` for the gate,
/// or `three-leg-extproc.json` on the ext_proc backend, whose third leg is
/// `extproc` (P11.5), for the backend comparison.
#[tokio::test]
#[ignore = "docker: cargo xtask e2e perf"]
async fn three_leg_latency_of_a_cache_hit_is_recorded() {
    const N: usize = 2000;
    let s = up_for_latency("legs", true).await;
    let (leg, file) = match s.backend {
        Backend::Module => ("module", "three-leg.json"),
        Backend::ExtProc => ("extproc", "three-leg-extproc.json"),
    };
    let direct = s.mock.url().await.unwrap();
    let plain = s.plain.clone().unwrap();
    let mock = s.direct_mock().await;
    for ns in ["ns", "t_region-b-leg__ns"] {
        mock.write(ns, &json!({"upsert_rows": [{"id": 1}]}))
            .await
            .unwrap()
            .ok()
            .unwrap();
    }
    let legs: [(&str, &str, &str, Option<&str>); 3] = [
        ("direct", &direct, "ns", None),
        ("envoy", &plain, "ns", None),
        (leg, &s.proxy, "ns", Some("region-b-leg")),
    ];
    let clients: Vec<_> = (0..4).map(|_| reqwest::Client::new()).collect();
    let mut samples: Vec<Vec<Duration>> = (0..4).map(|_| Vec::with_capacity(N)).collect();
    for round in 0..N + 200 {
        for (i, (_, base, ns, tenant)) in legs.iter().enumerate() {
            let (status, took) = query(&clients[i], base, ns, *tenant).await;
            assert_eq!(status, 200, "leg {i}");
            if round >= 200 {
                samples[i].push(took);
            }
        }
        // Never seen before, so a resolve; the namespace is not in the
        // mock, which answers 404 rather than running a query, so this
        // leg's upstream part is likely a little cheaper than Envoy's.
        let tenant = format!("region-b-miss{round}");
        let (status, took) = query(&clients[3], &s.proxy, "ns", Some(&tenant)).await;
        assert!(matches!(status, 200 | 404), "miss leg: {status}");
        if round >= 200 {
            samples[3].push(took);
        }
    }
    let mut out = serde_json::Map::new();
    let names = [legs[0].0, legs[1].0, legs[2].0, "miss"];
    for (i, name) in names.iter().enumerate() {
        samples[i].sort();
        out.insert(
            (*name).to_owned(),
            json!({"p50_us": percentile(&samples[i], 50), "p99_us": percentile(&samples[i], 99)}),
        );
    }
    out.insert("samples".into(), json!(N));
    let text = serde_json::to_string_pretty(&out).unwrap();
    eprintln!("three-leg: {text}");
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/perf");
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(format!("{dir}/{file}"), text).unwrap();
}
