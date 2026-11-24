//! The `write` Docker tier (P08): writes through stock Envoy and the `tpx`
//! module carry the tenant's key and context, never the client's, stream
//! without buffering, and cannot copy from another tenant. Run by `cargo
//! xtask e2e write`, which builds the images first and fails when Docker is
//! absent.

#![allow(clippy::disallowed_methods)]
// sampling Envoy's memory while a body streams needs the real clock

// Helpers outside test bodies may unwrap too: a failure is a failed test.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod stack;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use stack::{Stack, up};

/// The key the mock resolver's full grant names for `tenant`.
fn key(tenant: &str) -> String {
    format!("arn:aws:kms:local:000000000000:key/{tenant}")
}

/// The requests the mock received for physical namespace `ns`.
async fn received(s: &Stack, ns: &str) -> Vec<Value> {
    let path = format!("/v2/namespaces/{ns}");
    s.recorded()
        .await
        .into_iter()
        .filter(|r| r["path"].as_str().is_some_and(|p| p.starts_with(&path)))
        .collect()
}

/// The highest `allocated` Envoy's `/memory` reports until `stop`.
async fn peak_allocated(admin: String, stop: Arc<AtomicBool>) -> (u64, usize) {
    let http = reqwest::Client::new();
    let (mut peak, mut samples) = (0, 0);
    while !stop.load(Ordering::SeqCst) {
        samples += 1;
        let v: Value = http
            .get(format!("{admin}/memory"))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        peak = peak.max(v["allocated"].as_str().unwrap().parse().unwrap());
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    (peak, samples)
}

/// P08-AC6: a 256 MiB write streams through; Envoy holds a window of it,
/// never the whole body.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "docker: cargo xtask e2e write"]
async fn p08_ac6_a_256_mib_write_streams_through_in_bounded_memory() {
    let s = up("w-ac6", false).await;
    let tenant = "region-b-big";
    // Warm the grant, so the measured write decides on the worker.
    let warm = s
        .call(
            "POST",
            "/v2/namespaces/big",
            Some(tenant),
            Some(&json!({"upsert_rows": [{"id": 0}]})),
        )
        .await;
    assert_eq!(warm.status, 200, "{:?}", warm.body);
    // The mock reads up to turbopuffer's 256 MiB limit, and the module adds
    // the encryption member, so the client's body stops 4 KiB short of it.
    let target = (256 << 20) - (4 << 10);
    let mut body = Vec::with_capacity(target);
    body.extend_from_slice(b"{\"upsert_rows\":[");
    let blob = "x".repeat(1 << 20);
    let mut id = 1;
    while body.len() + blob.len() + 64 < target {
        if id > 1 {
            body.push(b',');
        }
        body.extend_from_slice(format!(r#"{{"id":{id},"blob":"{blob}"}}"#).as_bytes());
        id += 1;
    }
    let pad = target - body.len() - 32;
    body.extend_from_slice(format!(r#",{{"id":0,"blob":"{}"}}]}}"#, "y".repeat(pad)).as_bytes());
    let sent = body.len();
    let baseline = s.envoy_allocated().await;
    // Sample Envoy's allocation while the body streams.
    let stop = Arc::new(AtomicBool::new(false));
    let watcher = tokio::spawn(peak_allocated(s.admin.clone(), Arc::clone(&stop)));
    let got = tokio::time::timeout(
        Duration::from_mins(1),
        s.send_raw(&s.proxy, "/v2/namespaces/big", Some(tenant), &[], body),
    )
    .await
    .expect("the write finishes within a minute");
    stop.store(true, Ordering::SeqCst);
    let (peak, samples) = watcher.await.unwrap();
    assert!(
        samples >= 5,
        "only {samples} samples while the body streamed"
    );
    assert_eq!(got.status, 200, "{:?}", got.body);
    let rec = received(&s, "t_region-b-big__big").await;
    let last = rec.last().unwrap();
    let insert = format!(
        r#""encryption":{{"mode":"customer-managed","key_name":"{}","encryption_context":{{"tenant":"{tenant}"}}}},"#,
        key(tenant)
    );
    assert_eq!(last["body_len"], json!(sent + insert.len()));
    let grew = peak.saturating_sub(baseline);
    eprintln!(
        "ac6: {sent} bytes; Envoy allocated grew {grew} bytes over {baseline} ({samples} samples)"
    );
    assert!(grew < 32 << 20, "Envoy grew {grew} bytes");
}

/// A body that arrives while the headers wait on a resolve is held, then
/// scanned and sent with the key once the grant arrives.
#[tokio::test]
#[ignore = "docker: cargo xtask e2e write"]
async fn a_body_sent_during_a_slow_resolve_is_injected_on_resume() {
    let s = up("w-pause", false).await;
    let tenant = "slow-300-region-b-pause";
    let body = br#"{"upsert_rows":[{"id":1,"v":"a"}]}"#;
    let got = s
        .send_raw(
            &s.proxy,
            "/v2/namespaces/p",
            Some(tenant),
            &[],
            body.to_vec(),
        )
        .await;
    assert_eq!(got.status, 200, "{:?}", got.body);
    let rec = received(&s, &format!("t_{tenant}__p")).await;
    assert_eq!(rec.len(), 1, "{rec:?}");
    assert_eq!(
        rec[0]["body_text"].as_str().unwrap(),
        format!(
            r#"{{"encryption":{{"mode":"customer-managed","key_name":"{}","encryption_context":{{"tenant":"{tenant}"}}}},"upsert_rows":[{{"id":1,"v":"a"}}]}}"#,
            key(tenant)
        )
    );
}
