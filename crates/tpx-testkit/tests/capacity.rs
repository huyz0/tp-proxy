//! The `capacity` Docker tier: how many requests a second the module
//! serves on a set of CPUs, and how write latency grows with the body, up
//! to bulk upserts of 50,000 rows. It measures, and judges only P13-AC1
//! (a slow bridge slows writes and loses none); no gate runs it.
//! `cargo xtask e2e capacity`, one test at a time.
//!
//! Envoy runs `TPX_CAPACITY_ENVOY_CPUS` (default `0-1`) with one worker
//! per CPU. The mock, the resolver and this process, which generates the
//! load, run on `TPX_CAPACITY_OTHER_CPUS` (default `2-3`), so the proxy
//! does not share its CPUs with what loads it. The mock is a sink: it
//! reads every body and answers at once, so the upstream costs as little
//! as it can. Envoy's CPU time comes from its cgroup, which gives the CPU
//! cost of each request independent of what generated it.
//!
//! Records go to
//! `target/perf/capacity-<n>cpu-{queries,writes,capture,slow-bridge}.json`;
//! docs/product/perf/capacity.md reads them.

#![allow(clippy::disallowed_methods)]
// measuring real latency is the point
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod stack;

use std::time::Duration;

use serde_json::{Value, json};
use stack::capacity::{Target, blast, bulk, count_cpus, median, pin_self, saturate, send};
use stack::scale::{client, direct, memory, record, summary};
use stack::{Backend, Stack, Tuning, up_configured};

/// The tenant every module request is sent as: region `b`, the mock, with
/// a CMEK key, so writes get `encryption` injected as in production.
const TENANT: &str = "region-b-cap";

/// Client concurrency for the query runs.
const QUERY_CLIENTS: [usize; 3] = [16, 64, 256];
/// How long each saturated run is measured.
const WINDOW: Duration = Duration::from_secs(10);

/// Bulk sizes in rows, with the rounds of the latency run and the
/// concurrency of the throughput run at each.
const BULK: [(usize, usize, usize); 6] = [
    (1, 1000, 64),
    (10, 1000, 64),
    (100, 500, 32),
    (1_000, 200, 16),
    (10_000, 40, 4),
    (50_000, 12, 2),
];

fn env_or(key: &str, default: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| default.to_owned())
}

/// The stack on the CPUs the environment names, with this process pinned
/// away from Envoy's. Returns it with the record's file prefix.
async fn up(test: &str) -> (Stack, String) {
    up_capturing(test, None).await
}

/// As [`up`], with the capture bridge when `capture` is its config.
async fn up_capturing(test: &str, capture: Option<Value>) -> (Stack, String) {
    let envoy_cpus = env_or("TPX_CAPACITY_ENVOY_CPUS", "0-1");
    let other_cpus = env_or("TPX_CAPACITY_OTHER_CPUS", "2-3");
    pin_self(&other_cpus);
    let n = count_cpus(&envoy_cpus);
    let tune = Tuning {
        workers: Some(n),
        envoy_cpus: Some(envoy_cpus),
        other_cpus: Some(other_cpus),
        sink: true,
        ..Tuning::default()
    };
    let s = up_configured(Backend::Module, test, true, false, capture, &tune).await;
    (s, format!("capacity-{n}cpu"))
}

/// The three ways to the mock: straight to it, through Envoy alone, and
/// through the module.
async fn targets(s: &Stack, path: &str, body: &bytes::Bytes) -> [Target; 3] {
    let mock = direct(&s.mock, 8080).await;
    let envoy = direct(&s.envoy, 10001).await;
    let module = direct(&s.envoy, 10000).await;
    [(mock, None), (envoy, None), (module, Some(TENANT))].map(|(base, tenant)| Target {
        url: format!("{base}{path}"),
        tenant,
        body: body.clone(),
    })
}

/// Requests a second at saturation for a cache-hit query, through Envoy
/// alone and through the module, at each client count.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "docker: cargo xtask e2e capacity"]
async fn query_throughput_is_recorded() {
    let (s, prefix) = up("cap-q").await;
    let body = bytes::Bytes::from_static(br#"{"rank_by":["id","asc"],"top_k":10}"#);
    let [_, envoy, module] = targets(&s, "/v2/namespaces/ns/query", &body).await;
    let http = client();
    assert_eq!(send(&http, &module).await.0, 200, "the tenant resolves");
    let mut runs = Vec::new();
    for c in QUERY_CLIENTS {
        let alone = saturate(&http, c, &envoy, s.envoy.id(), WINDOW).await;
        let through = saturate(&http, c, &module, s.envoy.id(), WINDOW).await;
        runs.push(json!({"c": c, "envoy": alone, "module": through}));
    }
    record(&format!("{prefix}-queries.json"), &json!({"runs": runs}));
}

/// Unloaded latency by body size on all three paths, rounds alternating
/// their order; then each size at saturation through Envoy alone and the
/// module.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "docker: cargo xtask e2e capacity"]
async fn write_latency_and_throughput_by_bulk_size_are_recorded() {
    let (s, prefix) = up("cap-w").await;
    let http = client();
    let mut sizes = Vec::new();
    for (rows, rounds, c) in BULK {
        let body = bulk(rows);
        let legs = targets(&s, "/v2/namespaces/ns", &body).await;
        let latency = unloaded(&http, &legs, rounds).await;
        let alone = saturate(&http, c, &legs[1], s.envoy.id(), WINDOW).await;
        let through = saturate(&http, c, &legs[2], s.envoy.id(), WINDOW).await;
        sizes.push(json!({
            "rows": rows, "body_bytes": body.len(),
            "unloaded": latency,
            "saturated": {"envoy": alone, "module": through},
        }));
    }
    record(&format!("{prefix}-writes.json"), &json!({"sizes": sizes}));
}

/// One client, `rounds` rounds of one request per leg, the order turning
/// each round: each leg's latency, and the median per-round difference the
/// module adds over Envoy alone and over going straight to the mock.
async fn unloaded(http: &reqwest::Client, legs: &[Target; 3], rounds: usize) -> Value {
    for t in legs {
        assert_eq!(send(http, t).await.0, 200, "{}", t.url);
    }
    let mut took: [Vec<Duration>; 3] = Default::default();
    for round in 0..rounds {
        for k in 0..3 {
            let i = (round + k) % 3;
            let (status, d) = send(http, &legs[i]).await;
            assert_eq!(status, 200, "{}", legs[i].url);
            took[i].push(d);
        }
    }
    let diff = |a: usize, b: usize| {
        let xs = (0..rounds)
            .map(|r| took[a][r].as_micros().cast_signed() - took[b][r].as_micros().cast_signed())
            .collect();
        median(xs)
    };
    let (over_envoy, over_mock) = (diff(2, 1), diff(2, 0));
    for t in &mut took {
        t.sort_unstable();
    }
    json!({
        "mock": summary(&took[0]), "envoy": summary(&took[1]), "module": summary(&took[2]),
        "module_added_over_envoy_p50_us": over_envoy,
        "module_added_over_mock_p50_us": over_mock,
    })
}

/// Concurrent queries while large captured writes stream through, with the
/// capture bridge on: query and write latency and rate, and the peak memory
/// of Envoy and of the bridge. The bridge's memory is what streaming the
/// mirrored body to the claim-check store is meant to bound.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "docker: cargo xtask e2e capacity"]
async fn mixed_load_with_capture_is_recorded() {
    let (s, prefix) = up_capturing("cap-c", Some(json!({"join_timeout_ms": 5000}))).await;
    let http = client();
    let query = bytes::Bytes::from_static(br#"{"rank_by":["id","asc"],"top_k":10}"#);
    let [_, _, q] = targets(&s, "/v2/namespaces/ns/query", &query).await;
    let mut runs = Vec::new();
    for (rows, writers) in [(1_000, 8), (10_000, 4), (50_000, 2)] {
        let body = bulk(rows);
        let [_, _, w] = targets(&s, "/v2/namespaces/ns", &body).await;
        assert_eq!(send(&http, &q).await.0, 200, "the tenant resolves");
        assert_eq!(send(&http, &w).await.0, 200, "a captured write");
        let published0 = s.bridge_total("tpx_bridge_published_total").await;
        let base = (memory(s.bridge().id()), s.envoy_allocated().await);
        let until = std::time::Instant::now() + WINDOW * 2;
        let ((qs, qbad), (ws, wbad), (bridge_peak, envoy_peak)) = tokio::join!(
            blast(&http, 32, &q, until),
            blast(&http, writers, &w, until),
            peak_memory(s.bridge().id(), &s.admin, until),
        );
        let secs = (WINDOW * 2).as_secs_f64();
        // Wait for every write the proxy answered 200 to be published, or
        // give up after a minute and record how many were.
        let want = published0 + ws.len() as u64;
        let mut published = 0;
        for _ in 0..120 {
            published = s.bridge_total("tpx_bridge_published_total").await;
            if published >= want {
                break;
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        #[allow(clippy::cast_precision_loss)]
        runs.push(json!({
            "rows": rows, "body_bytes": body.len(), "writers": writers, "query_clients": 32,
            "queries": {"rps": (qs.len() as f64 / secs).round(), "latency": summary(&qs), "failed": qbad},
            "writes": {"rps": (ws.len() as f64 / secs * 10.0).round() / 10.0, "latency": summary(&ws), "failed": wbad},
            "published": published - published0,
            "bridge_anon_bytes": {"before": base.0, "peak": bridge_peak},
            "envoy_allocated_bytes": {"before": base.1, "peak": envoy_peak},
            "bridge_losses_so_far": losses(&s.bridge_metrics().await),
        }));
    }
    record(&format!("{prefix}-capture.json"), &json!({"runs": runs}));
}

/// P13-AC1: 8 clients send 2 MiB captured writes for 20 s to a bridge held
/// to a tenth of a CPU, so it spools more slowly than they send. Writes
/// slow down instead of losing captures: every 2xx is published, the bridge
/// counts no drop or gap, and Envoy's heap stays under its budget's bound.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "docker: cargo xtask e2e capacity"]
async fn p13_ac1_a_slow_bridge_slows_writes_and_loses_none() {
    const WRITERS: usize = 8;
    const MAX_UNACKED_BYTES: u64 = 64 << 20;
    let (s, prefix) = up_capturing("cap-p13-ac1", Some(json!({"join_timeout_ms": 5000}))).await;
    let workers = count_cpus(&env_or("TPX_CAPACITY_ENVOY_CPUS", "0-1")) as u64;
    let http = client();
    let body = (1_000..)
        .step_by(100)
        .map(bulk)
        .find(|b| b.len() >= 2 << 20)
        .unwrap();
    let [_, _, w] = targets(&s, "/v2/namespaces/ns", &body).await;
    assert_eq!(send(&http, &w).await.0, 200, "a captured write");
    let fast = blast(&http, WRITERS, &w, std::time::Instant::now() + WINDOW / 2).await;
    // Everything so far published, the bridge is slowed for the run.
    let published0 = wait_published(&s, fast.0.len() as u64 + 1).await;
    let throttled = std::process::Command::new("docker")
        .args(["update", "--cpus", "0.1", s.bridge().id()])
        .status()
        .unwrap();
    assert!(throttled.success(), "docker update");
    let base = s.envoy_allocated().await;
    let until = std::time::Instant::now() + WINDOW * 2;
    let ((ws, wbad), (_, envoy_peak)) = tokio::join!(
        blast(&http, WRITERS, &w, until),
        peak_memory(s.bridge().id(), &s.admin, until),
    );
    let published = wait_published(&s, published0 + ws.len() as u64).await;
    let lost = losses(&s.bridge_metrics().await);
    let bound = workers * MAX_UNACKED_BYTES + (64 << 20);
    #[allow(clippy::cast_precision_loss)]
    let rps = |n: usize, d: Duration| (n as f64 / d.as_secs_f64() * 10.0).round() / 10.0;
    record(
        &format!("{prefix}-slow-bridge.json"),
        &json!({
            "body_bytes": body.len(), "writers": WRITERS,
            "unthrottled_rps": rps(fast.0.len(), WINDOW / 2),
            "throttled": {"rps": rps(ws.len(), WINDOW * 2), "latency": summary(&ws), "failed": wbad},
            "published": published - published0,
            "envoy_allocated_bytes": {"before": base, "peak": envoy_peak, "bound": bound},
            "bridge_losses": lost,
        }),
    );
    // Fewer writes in 20 s throttled than in 5 s free: under a quarter of
    // the rate, so the bridge, not the clients, set the pace.
    assert!(
        ws.len() < fast.0.len(),
        "the throttled bridge slowed the writes: {} free, then {}",
        fast.0.len(),
        ws.len()
    );
    assert_eq!(wbad, 0, "no write was refused");
    assert_eq!(
        published - published0,
        ws.len() as u64,
        "every 2xx has a record"
    );
    assert!(lost.iter().all(|l| l.ends_with(" 0")), "{lost:?}");
    assert!(envoy_peak < bound, "Envoy heap {envoy_peak} over {bound}");
}

/// The bridge's published total once it reaches `want`, or after a
/// minute, whatever it is then.
async fn wait_published(s: &Stack, want: u64) -> u64 {
    let mut published = 0;
    for _ in 0..120 {
        published = s.bridge_total("tpx_bridge_published_total").await;
        if published >= want {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    published
}

/// The bridge's drop and gap counters, as rendered.
fn losses(metrics: &str) -> Vec<String> {
    metrics
        .lines()
        .filter(|l| {
            l.starts_with("tpx_bridge_dropped_total") || l.starts_with("tpx_bridge_gap_total")
        })
        .map(str::to_owned)
        .collect()
}

/// The highest bridge anonymous memory and Envoy heap seen until `until`,
/// sampled every 100 ms.
async fn peak_memory(bridge: &str, admin: &str, until: std::time::Instant) -> (u64, u64) {
    let (mut b, mut e) = (0, 0);
    while std::time::Instant::now() < until {
        b = b.max(memory(bridge));
        let v: Value = reqwest::get(format!("{admin}/memory"))
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        e = e.max(v["allocated"].as_str().unwrap().parse().unwrap());
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    (b, e)
}
