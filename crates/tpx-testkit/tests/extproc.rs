//! The `extproc` Docker tier (P11): what only the ext_proc backend can show.
//! The service crashes and Envoy fails closed, then serves again once it is
//! back; region `b` reaches cluster `b` through a cleared route cache; and
//! a 256 MiB write streams through the service in bounded memory. The
//! shared suites run on this backend with `cargo xtask e2e <tier>
//! --backend extproc`; this tier runs with `cargo xtask e2e extproc`.

#![allow(clippy::disallowed_methods)]
// waiting for Envoy to reconnect to a restarted service needs the real clock

// Helpers outside test bodies may unwrap too: a failure is a failed test.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod stack;

use std::time::Duration;

use serde_json::json;
use stack::writes::{big_write, received};
use stack::{Backend, Stack, up_with};
use tpx_testkit::services::EXTPROC_METRICS_PORT;

async fn query(s: &Stack, tenant: &str) -> u16 {
    s.call(
        "POST",
        "/v2/namespaces/o/query",
        Some(tenant),
        Some(&json!({"rank_by": ["id", "asc"], "top_k": 1})),
    )
    .await
    .status
}

/// P11-AC2: with the service down, Envoy fails closed with 500 rather than
/// pass an unrewritten request upstream; once the service is back, the
/// next request is served.
#[tokio::test]
#[ignore = "docker: cargo xtask e2e extproc"]
async fn p11_ac2_a_crashed_service_fails_closed_and_the_next_request_after_restart_succeeds() {
    let s = up_with(Backend::ExtProc, "x-ac2", false).await;
    s.direct_mock()
        .await
        .write("t_region-b-c__o", &json!({"upsert_rows": [{"id": 1}]}))
        .await
        .unwrap()
        .ok()
        .unwrap();
    assert_eq!(query(&s, "region-b-c").await, 200);
    let x = s.extproc.as_ref().unwrap();
    x.kill().await.unwrap();
    let before = s.recorded().await.len();
    assert_eq!(query(&s, "region-b-c").await, 500);
    assert_eq!(
        query(&s, "region-b-d").await,
        500,
        "a miss fails closed too"
    );
    assert_eq!(s.recorded().await.len(), before, "nothing went upstream");
    x.restart().await.unwrap();
    // Envoy reconnects on the next stream: the first request after the
    // service is ready is the one that must succeed.
    assert_eq!(
        query(&s, "region-b-c").await,
        200,
        "{}",
        s.brain_logs().await
    );
}

/// P11-AC3: region `b` reaches the mock, cluster `b`, and region `local`
/// reaches minifugu: the cleared route cache picks the cluster per request.
#[tokio::test]
#[ignore = "docker: cargo xtask e2e extproc"]
async fn p11_ac3_region_b_reaches_cluster_b_through_ext_proc() {
    let s = up_with(Backend::ExtProc, "x-ac3", false).await;
    let b = s
        .call(
            "POST",
            "/v2/namespaces/o",
            Some("region-b-x"),
            Some(&json!({"upsert_rows": [{"id": 1}]})),
        )
        .await;
    assert_eq!(b.status, 200, "{:?}", b.body);
    let rec = received(&s, "t_region-b-x__o").await;
    assert_eq!(rec.len(), 1);
    // The credential header the service sets never leaves Envoy (ADR 0026).
    let names: Vec<&str> = rec[0]["headers"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|h| h[0].as_str())
        .collect();
    assert!(names.contains(&"authorization"), "{names:?}");
    assert!(!names.contains(&"x-tpx-credential"), "{names:?}");
    let local = s
        .call(
            "POST",
            "/v2/namespaces/o",
            Some("acme"),
            Some(&json!({"upsert_rows": [{"id": 1}]})),
        )
        .await;
    assert_eq!(local.status, 200, "{:?}", local.body);
    assert!(received(&s, "t_acme__o").await.is_empty(), "local is not b");
    let rows = s
        .direct_minifugu()
        .await
        .query("t_acme__o", &json!({"rank_by": ["id", "asc"], "top_k": 10}))
        .await
        .unwrap();
    rows.ok().expect("minifugu holds the local write");
}

/// The service's resident set now and at its peak, from its side port.
async fn memory(s: &Stack) -> (u64, u64) {
    let x = s.extproc.as_ref().unwrap();
    let url = format!("{}/metrics", x.url_on(EXTPROC_METRICS_PORT).await.unwrap());
    let text = reqwest::get(url).await.unwrap().text().await.unwrap();
    let gauge = |name: &str| -> u64 {
        text.lines()
            .find_map(|l| l.strip_prefix(name)?.strip_prefix(' ')?.parse().ok())
            .unwrap_or_else(|| panic!("no {name} in\n{text}"))
    };
    (
        gauge("tpx_process_resident_bytes"),
        gauge("tpx_process_peak_resident_bytes"),
    )
}

/// P11-AC4: a 256 MiB write streams through the service; its peak resident
/// set stays under 32 MiB above the resident set before the write.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "docker: cargo xtask e2e extproc"]
async fn p11_ac4_a_256_mib_write_keeps_the_service_under_32_mib_above_baseline() {
    let s = up_with(Backend::ExtProc, "x-ac4", false).await;
    let tenant = "region-b-big";
    let warm = s
        .call(
            "POST",
            "/v2/namespaces/big",
            Some(tenant),
            Some(&json!({"upsert_rows": [{"id": 0}]})),
        )
        .await;
    assert_eq!(warm.status, 200, "{:?}", warm.body);
    let (baseline, _) = memory(&s).await;
    let body = big_write();
    let sent = body.len();
    let got = tokio::time::timeout(
        Duration::from_mins(2),
        s.send_raw(&s.proxy, "/v2/namespaces/big", Some(tenant), &[], body),
    )
    .await
    .expect("the write finishes within two minutes");
    assert_eq!(got.status, 200, "{:?}", got.body);
    let rec = received(&s, "t_region-b-big__big").await;
    let len = rec.last().unwrap()["body_len"].as_u64().unwrap();
    assert!(len > u64::try_from(sent).unwrap(), "the key went in: {len}");
    let (_, peak) = memory(&s).await;
    let grew = peak.saturating_sub(baseline);
    eprintln!("ac4: {sent} bytes; the service's peak grew {grew} bytes over {baseline}");
    assert!(grew < 32 << 20, "the service grew {grew} bytes");
}
