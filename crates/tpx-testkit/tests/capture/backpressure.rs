//! P13: captured writes wait for the bridge (ADR 0031).

use std::time::{Duration, Instant};

use serde_json::json;
use tpx_core::Route;

use super::stack::capture::{TENANT, TOPIC, barrier, capturing, physical, write};
use super::stack::code;

/// P13-AC2: each write's record is spooled before its 2xx reaches the
/// client: the bridge has counted the write's `spooled` ack by the time
/// the client reads the answer.
#[tokio::test]
#[ignore = "docker: cargo xtask e2e capture"]
async fn p13_ac2_a_write_is_spooled_before_it_is_answered() {
    let (s, _slot) = capturing("cap-p13-ac2").await;
    let series = "tpx_bridge_capture_acks_total{ack=\"spooled\"}";
    let before = s.bridge_metric(series).await;
    for i in 0..20u64 {
        let st = write(&s, "acked", &json!({"upsert_rows": [{"id": i}]})).await;
        assert_eq!(st, 200, "write {i}");
        assert!(
            s.bridge_metric(series).await > before + i,
            "write {i} answered before its record was spooled"
        );
    }
    s.wait_records(TOPIC, &physical("acked"), 20).await;
}

/// P13-AC3: with the bridge stopped, a captured write waits the admission
/// timeout and is refused 503 `capture_unavailable`, and turbopuffer never
/// sees it.
#[tokio::test]
#[ignore = "docker: cargo xtask e2e capture"]
async fn p13_ac3_a_stopped_bridge_refuses_writes_before_turbopuffer() {
    let (s, _slot) = capturing("cap-p13-ac3").await;
    barrier(&s, "warm").await;
    s.bridge().kill().await.unwrap();
    let t = Instant::now();
    let r = s
        .call(
            "POST",
            "/v2/namespaces/stopped",
            Some(TENANT),
            Some(&json!({"upsert_rows": [{"id": 1}]})),
        )
        .await;
    let waited = t.elapsed();
    assert_eq!(r.status, 503, "{:?}", r.body);
    assert_eq!(code(&r.body), "capture_unavailable");
    assert_eq!(r.headers["retry-after"], "1");
    assert!(
        waited >= Duration::from_millis(4_500) && waited < Duration::from_secs(8),
        "waited {waited:?}"
    );
    let phys = physical("stopped");
    let seen = s
        .recorded()
        .await
        .iter()
        .filter(|r| r["path"].as_str().is_some_and(|p| p.contains(&phys)))
        .count();
    assert_eq!(seen, 0, "turbopuffer saw the refused write");
}

/// P13-AC4: a bridge restarted while writes arrive only slows them: each
/// is answered 2xx, and each has its record.
#[tokio::test]
#[ignore = "docker: cargo xtask e2e capture"]
async fn p13_ac4_a_bridge_restart_only_slows_writes() {
    let (s, _slot) = capturing("cap-p13-ac4").await;
    barrier(&s, "warm").await;
    let writer = async {
        let mut n = 0usize;
        let t = Instant::now();
        while t.elapsed() < Duration::from_secs(6) {
            let st = write(&s, "restart", &json!({"upsert_rows": [{"id": n}]})).await;
            assert_eq!(st, 200, "write {n}");
            n += 1;
        }
        n
    };
    let restart = async {
        tokio::time::sleep(Duration::from_secs(1)).await;
        s.bridge().restart().await.unwrap();
    };
    let (n, ()) = tokio::join!(writer, restart);
    let got = s.wait_records(TOPIC, &physical("restart"), n).await;
    let mut ids = super::stack::capture::ids(&got);
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(
        ids,
        (0..).take(n).collect::<Vec<u64>>(),
        "every answered write"
    );
}

/// P13-AC7: 1,000 sequential captured operations on one namespace, small
/// and large writes with namespace deletes among them, are recorded in the
/// order sent.
#[tokio::test]
#[ignore = "docker: cargo xtask e2e capture"]
async fn p13_ac7_mixed_sizes_and_deletes_keep_their_order() {
    let (s, _slot) = capturing("cap-p13-ac7").await;
    let large = "x".repeat(256 << 10);
    let mut want = Vec::new();
    for i in 0..1_000u64 {
        if i % 7 == 6 {
            let r = s
                .call("DELETE", "/v2/namespaces/mixed", Some(TENANT), None)
                .await;
            assert!(r.status < 300, "delete {i}: {}", r.status);
            want.push(None);
            continue;
        }
        let row = if i % 2 == 1 {
            json!({"id": i, "blob": large})
        } else {
            json!({"id": i})
        };
        let st = write(&s, "mixed", &json!({"upsert_rows": [row]})).await;
        assert_eq!(st, 200, "write {i}");
        want.push(Some(i));
    }
    let got = s.wait_records(TOPIC, &physical("mixed"), want.len()).await;
    let seen: Vec<Option<u64>> = got
        .iter()
        .map(|r| {
            let m = r.decode().meta;
            if m.route == Route::DeleteNamespace {
                return None;
            }
            let v: serde_json::Value = serde_json::from_str(&r.value).unwrap();
            v["upsert_rows"][0]["id"].as_u64()
        })
        .collect();
    assert_eq!(seen, want);
}
