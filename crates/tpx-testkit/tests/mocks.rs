//! The `mocks` Docker tier: minifugu, the mock and a stock Envoy, started
//! through the testkit helpers. Run by `cargo xtask e2e mocks`, which builds
//! the images first and fails when Docker is absent.

use std::time::{Duration, Instant};

use serde_json::json;
use tpx_testkit::envoy::proxy_bootstrap;
use tpx_testkit::services::{envoy, minifugu, mock_tpuf};
use tpx_testkit::{Network, TpufClient, assert_absent, start};

const KEY: &str = "tpuf_test_key";

#[tokio::test]
#[ignore = "docker: cargo xtask e2e mocks"]
async fn p02_ac1_minifugu_refuses_an_unknown_write_field_the_mock_accepts() {
    let net = Network::create("ac1").await.unwrap();
    let strict = start(minifugu(), &net).await.unwrap();
    let lenient = start(mock_tpuf(), &net).await.unwrap();
    let body = json!({"upsert_rows": [{"id": 1}], "not_a_turbopuffer_field": true});
    let mock = TpufClient::new(&lenient.url().await.unwrap(), KEY).unwrap();
    let r = mock.write("ns", &body).await.unwrap();
    assert_eq!(r.status, 200, "{:?}", r.body);
    let mf = TpufClient::new(&strict.url().await.unwrap(), KEY).unwrap();
    let r = mf.write("ns", &body).await.unwrap();
    assert_eq!(r.status, 400, "{:?}", r.body);
    assert!(
        r.body["error"]
            .as_str()
            .unwrap()
            .contains("unsupported write field"),
        "{:?}",
        r.body
    );
}

#[tokio::test]
#[ignore = "docker: cargo xtask e2e mocks"]
async fn p02_ac6_minifugu_returns_the_rows_the_client_wrote() {
    let net = Network::create("ac6").await.unwrap();
    let mf = start(minifugu(), &net).await.unwrap();
    let c = TpufClient::new(&mf.url().await.unwrap(), KEY).unwrap();
    let rows = json!({"upsert_rows": [{"id": 1, "t": "a"}, {"id": 2, "t": "b"}]});
    c.write("orders", &rows).await.unwrap().ok().unwrap();
    let q = json!({"rank_by": ["id", "asc"], "top_k": 10, "include_attributes": ["t"]});
    let got = c.query("orders", &q).await.unwrap().ok().unwrap();
    assert_eq!(
        got["rows"],
        json!([{"id": 1, "t": "a"}, {"id": 2, "t": "b"}])
    );
}

/// P02-AC5 on the real clock, through Docker's port forwarding.
#[tokio::test]
#[ignore = "docker: cargo xtask e2e mocks"]
#[allow(clippy::disallowed_methods)] // measuring real latency is the point
async fn p02_ac5_mock_latency_sets_the_query_p50_in_the_container() {
    // A latency-0 mock, queried in turn with the slow one, carries the same
    // host, docker-proxy and contention cost, so the difference is what
    // MOCK_LATENCY_MS adds, even while other tests start containers.
    let net = Network::create("ac5").await.unwrap();
    let slow = start(mock_tpuf().with_env("MOCK_LATENCY_MS", "5"), &net)
        .await
        .unwrap();
    let base = start(mock_tpuf().with_alias("base"), &net).await.unwrap();
    let q = json!({"rank_by": ["id", "asc"]});
    let mut clients = Vec::new();
    for m in [&slow, &base] {
        let c = TpufClient::new(&m.url().await.unwrap(), KEY).unwrap();
        c.write("ns", &json!({"upsert_rows": [{"id": 1}]}))
            .await
            .unwrap()
            .ok()
            .unwrap();
        clients.push(c);
    }
    let mut samples = [Vec::new(), Vec::new()];
    for _ in 0..100 {
        for (c, s) in clients.iter().zip(samples.iter_mut()) {
            let t = Instant::now();
            assert_eq!(c.query("ns", &q).await.unwrap().status, 200);
            s.push(t.elapsed());
        }
    }
    let [p50, base_p50] = samples.map(|mut s| {
        s.sort();
        s[50]
    });
    let added = p50.saturating_sub(base_p50);
    assert!(
        p50 >= Duration::from_millis(5)
            && added >= Duration::from_micros(4500)
            && added < Duration::from_millis(6),
        "p50 {p50:?}, latency-0 p50 {base_p50:?}, added {added:?}"
    );
}

#[tokio::test]
#[ignore = "docker: cargo xtask e2e mocks"]
async fn stock_envoy_forwards_to_the_mock_and_the_recording_shows_it() {
    let net = Network::create("envoy").await.unwrap();
    let m = start(mock_tpuf(), &net).await.unwrap();
    let bootstrap = proxy_bootstrap(10000, &m.internal_addr()).unwrap();
    let e = start(envoy(&bootstrap, 10000, None), &net).await.unwrap();
    let through = TpufClient::new(&e.url().await.unwrap(), KEY).unwrap();
    let r = through
        .write("ns", &json!({"upsert_rows": [{"id": 7}]}))
        .await
        .unwrap();
    assert_eq!(r.status, 200, "{:?}", r.body);
    let direct = TpufClient::new(&m.url().await.unwrap(), KEY).unwrap();
    let rec = direct.mock_requests().await.unwrap();
    assert_eq!(rec.len(), 1);
    let headers = rec[0]["headers"].as_array().unwrap();
    let has = |name: &str| headers.iter().any(|h| h[0] == name);
    assert!(has("x-request-id"), "Envoy adds a request id: {headers:?}");
    assert!(headers.contains(&json!(["authorization", format!("Bearer {KEY}")])));
    assert_eq!(rec[0]["body"]["upsert_rows"][0]["id"], 7);
    // The key never reaches either log. The positive control: the same scan
    // finds it in the mock's recording, which holds it by design.
    let recording = serde_json::to_string(&rec).unwrap();
    assert!(assert_absent("recording", &recording, &[KEY]).is_err());
    assert_absent("envoy log", &e.logs().await.unwrap(), &[KEY]).unwrap();
    assert_absent("mock log", &m.logs().await.unwrap(), &[KEY]).unwrap();
}

#[tokio::test]
#[ignore = "docker: cargo xtask e2e mocks"]
async fn mock_faults_reach_the_client() {
    let net = Network::create("faults").await.unwrap();
    let m = start(mock_tpuf(), &net).await.unwrap();
    let c = TpufClient::new(&m.url().await.unwrap(), KEY).unwrap();
    assert_eq!(c.metadata("fault-429-x").await.unwrap().status, 429);
    assert_eq!(c.metadata("fault-503-x").await.unwrap().status, 503);
    let err = c.metadata("reset-x").await.unwrap_err();
    assert!(!err.is_empty());
    let unauthenticated = TpufClient::without_key(&m.url().await.unwrap()).unwrap();
    assert_eq!(unauthenticated.metadata("x").await.unwrap().status, 401);
    let logs = m.logs().await.unwrap();
    assert!(logs.contains("listening"), "{logs}");
    c.mock_reset().await.unwrap();
    assert!(c.mock_requests().await.unwrap().is_empty());
}
