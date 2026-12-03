//! A capture lost after turbopuffer applied the write, through real Envoy
//! (P19, M12 of the review).

use serde_json::json;

use super::stack::capture::{TOPIC, barrier, capturing_with, physical, write};

/// P19-AC2: a captured write whose body the bridge cannot keep (here over
/// a small `max_body_bytes`) is still applied and answered 2xx, since
/// turbopuffer has it; the brain counts it `capture_lost`, the bridge
/// counts the gap, and no record is published.
#[tokio::test]
#[ignore = "docker: cargo xtask e2e capture"]
async fn p19_ac2_a_capture_lost_after_the_write_is_counted_and_answered() {
    let config = json!({"join_timeout_ms": 2000, "inline_cap_bytes": 1024, "max_body_bytes": 4096});
    let (s, _slot) = capturing_with("cap-p19-ac2", config).await;
    barrier(&s, "warm").await;
    let gaps = s.bridge_total("tpx_bridge_gap_total").await;
    let big = json!({"upsert_rows": [{"id": 1, "blob": "x".repeat(16 << 10)}]});
    assert_eq!(write(&s, "lost", &big).await, 200);
    let phys = physical("lost");
    let applied = s
        .recorded()
        .await
        .iter()
        .filter(|r| r["path"].as_str().is_some_and(|p| p.contains(&phys)))
        .count();
    assert_eq!(applied, 1, "turbopuffer applied the write");
    let mut lost = 0.0;
    for _ in 0..50 {
        lost = s
            .prometheus()
            .await
            .lines()
            .filter(|l| {
                !l.starts_with('#') && l.contains("tpx_capture_total") && l.contains("capture_lost")
            })
            .filter_map(|l| l.rsplit(' ').next()?.parse::<f64>().ok())
            .sum();
        if lost >= 1.0 && s.bridge_total("tpx_bridge_gap_total").await > gaps {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    assert!(lost >= 1.0, "the brain counted no capture_lost");
    assert!(
        s.bridge_total("tpx_bridge_gap_total").await > gaps,
        "the bridge counted no gap"
    );
    // A small write after it is captured as usual, and the lost one has no
    // record before it.
    assert_eq!(
        write(&s, "lost", &json!({"upsert_rows": [{"id": 2}]})).await,
        200
    );
    let got = s.wait_records(TOPIC, &phys, 1).await;
    let v: serde_json::Value = serde_json::from_str(&got[0].value).unwrap();
    assert_eq!(v["upsert_rows"][0]["id"], 2);
}
