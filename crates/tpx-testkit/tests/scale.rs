//! The `scale` Docker tier (P12): the concurrency sweep, the cold-start
//! storm, and the soak with a resolver outage in it. Each writes a record
//! under `target/perf/` that the P12 gate judges against
//! `xtask/src/budgets.rs`. Run by `cargo xtask e2e scale [--backend
//! extproc]`, one test at a time: each measures, and side by side they
//! would load each other.

#![allow(clippy::disallowed_methods)]
// measuring real latency is the point

// Helpers outside test bodies may unwrap too: a failure is a failed test.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod stack;

use std::time::{Duration, Instant};

use serde_json::{Value, json};
use stack::scale::{Legs, client, closed_loop, direct, paced_loop, query, record, summary};
use stack::{Backend, up, up_for_latency};

#[path = "scale/soak.rs"]
mod soak;

/// The concurrency levels of the sweep.
const LEVELS: [usize; 4] = [1, 8, 32, 128];
/// The warm-up before each measured run.
const SLICE: Duration = Duration::from_secs(1);

fn leg_name(b: Backend) -> &'static str {
    match b {
        Backend::Module => "module",
        Backend::ExtProc => "extproc",
    }
}

fn suffix(b: Backend) -> &'static str {
    match b {
        Backend::Module => "",
        Backend::ExtProc => "-extproc",
    }
}

/// How long the saturated run lasts, and each level.
const SATURATION: Duration = Duration::from_secs(8);
const LEVEL: Duration = Duration::from_secs(10);
/// Measurements per level. Host noise on a shared machine rarely spans all
/// three; a cost the brain adds shows in every one (ADR 0029).
const ATTEMPTS: usize = 3;
/// The share of Envoy alone's saturated throughput the sweep offers.
const LOAD: f64 = 0.25;

/// P12-AC1, judged below saturation (ADR 0029). Every client alternates
/// request by request between Envoy alone and the brain on a cache hit, so
/// both legs see the same host at the same moments. First 128 clients query
/// back to back, which gives both legs' saturated throughput. Then at each
/// level `c` clients share a quarter of that rate, measured three times.
/// Writes `sweep.json` (or
/// `sweep-extproc.json`).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "docker: cargo xtask e2e scale"]
async fn p12_ac1_the_concurrency_sweep_is_recorded() {
    let s = up_for_latency("sweep", true).await;
    let mock = s.direct_mock().await;
    for ns in ["ns", "t_region-b-sweep__ns"] {
        mock.write(ns, &json!({"upsert_rows": [{"id": 1}]}))
            .await
            .unwrap()
            .ok()
            .unwrap();
    }
    let plain = direct(&s.envoy, 10001).await;
    let proxy = direct(&s.envoy, 10000).await;
    let http = client();
    let legs: Legs = [(plain, None), (proxy, Some("region-b-sweep"))];
    assert_eq!(query(&http, &legs[1].0, "ns", legs[1].1).await.0, 200);
    let leg = leg_name(s.backend);
    let top = *LEVELS.last().unwrap();
    closed_loop(&http, top, &legs, Instant::now() + SLICE).await;
    let (sat, bad) = closed_loop(&http, top, &legs, Instant::now() + SATURATION).await;
    assert_eq!(bad, 0, "saturated: {bad} requests failed");
    // Both legs share the clients, so their sum is the host's throughput.
    #[allow(clippy::cast_precision_loss)]
    let rps = (sat[0].len() + sat[1].len()) as f64 / SATURATION.as_secs_f64();
    let rate = rps * LOAD;
    let mut levels = Vec::new();
    for c in LEVELS {
        paced_loop(&http, c, rate, &legs, Instant::now() + SLICE).await;
        let mut attempts = Vec::new();
        for _ in 0..ATTEMPTS {
            let (got, bad) = paced_loop(&http, c, rate, &legs, Instant::now() + LEVEL).await;
            assert_eq!(bad, 0, "c={c}: {bad} requests failed");
            attempts.push(json!({"envoy": summary(&got[0]), leg: summary(&got[1])}));
        }
        levels.push(json!({"c": c, "attempts": attempts}));
    }
    record(
        &format!("sweep{}.json", suffix(s.backend)),
        &json!({
            "backend": leg, "leg": leg, "rate_rps": rate,
            "saturated": {"c": top, "rps": rps, "envoy": summary(&sat[0]), leg: summary(&sat[1])},
            "levels": levels,
        }),
    );
}

/// 1,000 requests for one new tenant arrive at once while its resolve is
/// held 500 ms: the resolver must be called once (`COLD_STORM_RESOLVER_CALLS`).
/// Writes `cold-storm.json` (or `cold-storm-extproc.json`).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "docker: cargo xtask e2e scale"]
async fn cold_start_storm_calls_the_resolver_once() {
    const N: usize = 1000;
    let s = up("storm", false).await;
    let proxy = direct(&s.envoy, 10000).await;
    let http = client();
    let before = s.resolver_calls().await;
    let tasks: Vec<_> = (0..N)
        .map(|_| {
            let (http, proxy) = (http.clone(), proxy.clone());
            tokio::spawn(async move {
                query(&http, &proxy, "o", Some("slow-500-region-b-storm"))
                    .await
                    .0
            })
        })
        .collect();
    let mut statuses = std::collections::BTreeMap::<u16, usize>::new();
    for t in tasks {
        *statuses.entry(t.await.unwrap()).or_default() += 1;
    }
    let calls = s.resolver_calls().await - before;
    let by_status: serde_json::Map<String, Value> = statuses
        .iter()
        .map(|(k, v)| (k.to_string(), json!(v)))
        .collect();
    record(
        &format!("cold-storm{}.json", suffix(s.backend)),
        &json!({"requests": N, "resolver_calls": calls, "statuses": by_status}),
    );
    // The mock holds no such namespace: its 404 means routed.
    assert_eq!(statuses.get(&404), Some(&N), "{statuses:?}");
    assert_eq!(calls, 1);
}
