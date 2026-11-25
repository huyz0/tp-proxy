//! The `write` Docker tier (P08): writes through stock Envoy and the `tpx`
//! module carry the tenant's key and context, never the client's, stream
//! without buffering, refuse a compressed body, and what the key adds to a
//! 1 MiB write is recorded for the gate. Run by `cargo
//! xtask e2e write`, which builds the images first and fails when Docker is
//! absent.

#![allow(clippy::disallowed_methods)]
// sampling Envoy's memory while a body streams needs the real clock

// Helpers outside test bodies may unwrap too: a failure is a failed test.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod stack;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use stack::writes::{big_write, encryption_refused, key, member, received};
use stack::{Backend, up};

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
    let body = big_write();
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
/// P08-AC1: key and context go in; the rows arrive unchanged.
#[tokio::test]
#[ignore = "docker: cargo xtask e2e write"]
async fn p08_ac1_the_mock_receives_the_key_and_context_and_the_rows_unchanged() {
    let s = up("w-ac1", false).await;
    let tenant = "region-b-acme";
    let rows = json!([{"id": 1, "v": [0.25, 0.5]}, {"id": 2, "title": "two"}]);
    let r = s
        .call(
            "POST",
            "/v2/namespaces/orders",
            Some(tenant),
            Some(&json!({"upsert_rows": rows})),
        )
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    let rec = received(&s, "t_region-b-acme__orders").await;
    assert_eq!(rec.len(), 1, "{rec:?}");
    assert_eq!(rec[0]["body"]["encryption"], member(tenant));
    assert_eq!(rec[0]["body"]["upsert_rows"], rows);
    assert!(
        rec[0]["body_text"]
            .as_str()
            .unwrap()
            .starts_with(r#"{"encryption":"#)
    );
    let meta = s
        .direct_mock()
        .await
        .metadata("t_region-b-acme__orders")
        .await
        .unwrap();
    assert_eq!(meta.ok().unwrap()["encryption"], member(tenant));
    // P12: the CMEK key name is a secret too (docs/standards/security.md):
    // it reached upstream above, which is the scan's positive control, and
    // it reaches no log.
    let key = member(tenant)["key_name"].as_str().unwrap().to_owned();
    let recording = serde_json::to_string(&rec).unwrap();
    assert!(tpx_testkit::assert_absent("recording", &recording, &[&key]).is_err());
    let (brain, resolver) = (s.brain_logs().await, s.resolver.logs().await.unwrap());
    // Captured logs, not empty strings: each holds its startup line.
    assert!(brain.contains("starting main dispatch loop"), "{brain}");
    assert!(
        resolver.contains("tpx-mock-resolver: resolving on"),
        "{resolver}"
    );
    let logs = format!("{brain}\n{resolver}");
    tpx_testkit::assert_absent("envoy and resolver logs", &logs, &[&key]).unwrap();
}
/// P08-AC2: a key without context: no context field, and minifugu keeps
/// the key.
#[tokio::test]
#[ignore = "docker: cargo xtask e2e write"]
async fn p08_ac2_a_key_without_context_reaches_minifugu_and_the_mock_without_the_field() {
    let s = up("w-ac2", false).await;
    let rows = json!({"upsert_rows": [{"id": 1}]});
    let r = s
        .call(
            "POST",
            "/v2/namespaces/orders",
            Some("noctx-acme"),
            Some(&rows),
        )
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    let meta = s
        .direct_minifugu()
        .await
        .metadata("t_noctx-acme__orders")
        .await
        .unwrap();
    let meta = meta.ok().unwrap();
    assert_eq!(
        meta["encryption"]["cmek"]["key_name"],
        json!(key("noctx-acme")),
        "{meta}"
    );
    let tenant = "region-b-noctx-acme";
    let r = s
        .call("POST", "/v2/namespaces/orders", Some(tenant), Some(&rows))
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    let rec = received(&s, &format!("t_{tenant}__orders")).await;
    assert_eq!(
        rec[0]["body"]["encryption"],
        json!({"mode": "customer-managed", "key_name": key(tenant)})
    );
}
/// P08-AC3: without `kms` the forwarded body is the client's, byte for byte.
#[tokio::test]
#[ignore = "docker: cargo xtask e2e write"]
async fn p08_ac3_without_kms_the_upstream_body_is_byte_identical() {
    let s = up("w-ac3", false).await;
    let tenant = "region-b-nokms-acme";
    // Odd spacing and key order that any re-serialization would change.
    let body =
        "{ \"upsert_rows\" : [ {\"v\":1.50, \"id\":7} ] ,\"distance_metric\":\"cosine_distance\" }";
    let r = s
        .send_raw(
            &s.proxy,
            "/v2/namespaces/orders",
            Some(tenant),
            &[],
            body.as_bytes().to_vec(),
        )
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    let rec = received(&s, &format!("t_{tenant}__orders")).await;
    assert_eq!(rec[0]["body_text"], json!(body));
}
/// P08-AC4: a client `encryption` is refused for every grant case.
#[tokio::test]
#[ignore = "docker: cargo xtask e2e write"]
async fn p08_ac4_a_client_encryption_is_400_for_every_grant_case() {
    let s = up("w-ac4", false).await;
    for tenant in [
        "region-b-acme",
        "region-b-noctx-acme",
        "region-b-nokms-acme",
    ] {
        encryption_refused(
            &s,
            &s.proxy,
            Some(tenant),
            "orders",
            &format!("t_{tenant}__orders"),
        )
        .await
        .unwrap();
    }
    // A capitalised key is another key to the scanner; minifugu refuses it
    // as an unknown field (the P04 open question, for real turbopuffer).
    let body = json!({"Encryption": {"mode": "default"}, "upsert_rows": [{"id": 1}]});
    let r = s
        .call("POST", "/v2/namespaces/caps", Some("acme"), Some(&body))
        .await;
    assert_eq!(r.status, 400, "{:?}", r.body);
}
/// P08-AC7: a compressed write never reaches upstream.
#[tokio::test]
#[ignore = "docker: cargo xtask e2e write"]
async fn p08_ac7_a_gzip_write_is_415() {
    let s = up("w-ac7", false).await;
    let r = s
        .send_raw(
            &s.proxy,
            "/v2/namespaces/z",
            Some("region-b-acme"),
            &[("content-encoding", "gzip")],
            b"\x1f\x8b".to_vec(),
        )
        .await;
    assert_eq!(r.status, 415, "{:?}", r.body);
    assert_eq!(stack::code(&r.body), "compressed_body_not_supported");
    assert!(s.recorded().await.is_empty());
}

/// A 1 MiB write as a client sends it, 1,024 rows of about 1 KiB, and the
/// same write as the module forwards it for `tenant`'s full grant.
fn mib_writes(tenant: &str) -> (Vec<u8>, Vec<u8>) {
    let text = "x".repeat(1024);
    let rows: Vec<_> = (0..1024).map(|i| json!({"id": i, "text": text})).collect();
    let plain = serde_json::to_vec(&json!({"upsert_rows": rows})).unwrap();
    let keyed = json!({"encryption": member(tenant), "upsert_rows": rows});
    (plain, serde_json::to_vec(&keyed).unwrap())
}

/// One write of `body` to `base`, timed to the last response byte.
async fn timed_write(
    http: &reqwest::Client,
    base: &str,
    ns: &str,
    tenant: Option<&str>,
    body: &[u8],
) -> Duration {
    let mut r = http
        .post(format!("{base}/v2/namespaces/{ns}"))
        .bearer_auth(stack::CLIENT_TOKEN)
        .header("content-type", "application/json")
        .body(body.to_vec());
    if let Some(t) = tenant {
        r = r.header("x-tenant", t);
    }
    let t = Instant::now();
    let resp = r.send().await.unwrap();
    let status = resp.status().as_u16();
    resp.bytes().await.unwrap();
    let took = t.elapsed();
    assert_eq!(status, 200, "{base} {ns}");
    took
}

/// A leg: its name, base URL, namespace, tenant header and body.
type Leg<'a> = (&'a str, &'a str, &'a str, Option<&'a str>, &'a [u8]);

/// P08-AC9: the same 1 MiB write through the module for a grant with a key
/// and for one without, each against Envoy alone sending what the module
/// forwards, so the mock's own cost for the bigger body cancels. The four
/// legs run back to back each round, in alternating order, and the gate
/// judges the median of the per-round `(cmek - envoy_cmek) - (plain -
/// envoy_plain)` against `CMEK_WRITE_ADDED_P50_US`. Writes
/// `target/perf/cmek-write.json`, or `cmek-write-extproc.json` on the
/// ext_proc backend, so a run there never stands in for the module's.
#[tokio::test]
#[ignore = "docker: cargo xtask e2e write"]
async fn p08_ac9_the_latency_cmek_adds_to_a_1_mib_write_is_recorded() {
    const N: usize = 500;
    let s = up("w-ac9", true).await;
    let plain_base = s.plain.clone().unwrap();
    let tenant = "region-b-acme";
    let (body, keyed) = mib_writes(tenant);
    assert!(body.len() >= 1 << 20, "{}", body.len());
    let legs: [Leg<'_>; 4] = [
        ("cmek", &s.proxy, "big", Some(tenant), &body),
        ("envoy_cmek", &plain_base, "e_cmek", None, &keyed),
        ("plain", &s.proxy, "big", Some("region-b-nokms-acme"), &body),
        ("envoy_plain", &plain_base, "e_plain", None, &body),
    ];
    let clients: Vec<_> = legs.iter().map(|_| reqwest::Client::new()).collect();
    let mut samples: Vec<Vec<i128>> = legs.iter().map(|_| Vec::with_capacity(N)).collect();
    let mock = s.direct_mock().await;
    for round in 0..N + 20 {
        // The mock records every body; forget them before they pile up.
        if round % 25 == 0 {
            mock.mock_reset().await.unwrap();
        }
        for k in 0..legs.len() {
            let i = if round % 2 == 0 {
                k
            } else {
                legs.len() - 1 - k
            };
            let (_, base, ns, tenant, body) = legs[i];
            let took = timed_write(&clients[i], base, ns, tenant, body).await;
            if round >= 20 {
                samples[i].push(took.as_micros().cast_signed());
            }
        }
    }
    let mut added: Vec<i128> = (0..N)
        .map(|r| (samples[0][r] - samples[1][r]) - (samples[2][r] - samples[3][r]))
        .collect();
    added.sort_unstable();
    let mut out = serde_json::Map::new();
    out.insert(
        "paired_added_p50_us".into(),
        json!(i64::try_from(added[N / 2]).unwrap()),
    );
    for (i, (name, ..)) in legs.iter().enumerate() {
        samples[i].sort_unstable();
        out.insert(
            (*name).to_owned(),
            json!({"p50_us": i64::try_from(samples[i][N / 2]).unwrap()}),
        );
    }
    out.insert("samples".into(), json!(N));
    out.insert("body_bytes".into(), json!(body.len()));
    let text = serde_json::to_string_pretty(&out).unwrap();
    eprintln!("cmek-write: {text}");
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/perf");
    std::fs::create_dir_all(dir).unwrap();
    let file = match s.backend {
        Backend::Module => "cmek-write.json",
        Backend::ExtProc => "cmek-write-extproc.json",
    };
    std::fs::write(format!("{dir}/{file}"), text).unwrap();
}
