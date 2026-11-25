//! The `capacity` Docker tier: how many requests a second the module
//! serves on a set of CPUs, and how write latency grows with the body, up
//! to bulk upserts of 50,000 rows. It measures and judges nothing; no gate
//! runs it. `cargo xtask e2e capacity`, one test at a time.
//!
//! Envoy runs `TPX_CAPACITY_ENVOY_CPUS` (default `0-1`) with one worker
//! per CPU. The mock, the resolver and this process, which generates the
//! load, run on `TPX_CAPACITY_OTHER_CPUS` (default `2-3`), so the proxy
//! does not share its CPUs with what loads it. The mock is a sink: it
//! reads every body and answers at once, so the upstream costs as little
//! as it can. Envoy's CPU time comes from its cgroup, which gives the CPU
//! cost of each request independent of what generated it.
//!
//! Records go to `target/perf/capacity-<n>cpu-{queries,writes}.json`;
//! docs/product/perf/capacity.md reads them.

#![allow(clippy::disallowed_methods)]
// measuring real latency is the point
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod stack;

use std::time::Duration;

use serde_json::{Value, json};
use stack::capacity::{Target, bulk, count_cpus, median, pin_self, saturate, send};
use stack::scale::{client, direct, record, summary};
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
    let s = up_configured(Backend::Module, test, true, false, None, &tune).await;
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
