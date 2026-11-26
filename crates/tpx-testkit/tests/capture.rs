//! The `capture` Docker tier (P09, P13): the module streams each captured
//! write to the bridge, which spools and publishes it; read with `rpk`. Run by
//! `cargo xtask e2e capture`, which builds the images first.

#![allow(clippy::disallowed_methods)]
// AC7 measures real latency

// Helpers outside test bodies may unwrap too: a failure is a failed test.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "capture/backpressure.rs"]
mod backpressure;
#[path = "capture/routes.rs"]
mod routes;
mod stack;

use std::time::Instant;

use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use stack::capture::{
    DLQ, Raw, SOURCE_KEY, TENANT, TOPIC, barrier, capturing, capturing_alone, ids, physical, scan,
    write,
};
use stack::writes::{member, received};
use stack::{CLIENT_TOKEN, UPSTREAM_KEY};
use tpx_core::Route;
use tpx_core::capture::{DeadLetterReason, header};

/// P09-AC1: one record, keyed by the physical namespace, holding the body
/// as forwarded and every header. P13-AC10: less the injected `encryption`,
/// so the tenant's key name never reaches Kafka (ADR 0032).
#[tokio::test]
#[ignore = "docker: cargo xtask e2e capture"]
async fn p09_ac1_a_successful_write_is_one_record_with_every_header() {
    let (s, _slot) = capturing("cap-ac1").await;
    let body = json!({"upsert_rows": [{"id": 7, "v": "a"}]});
    assert_eq!(write(&s, "orders", &body).await, 200);
    barrier(&s, "after").await;
    let got = s.records(TOPIC).await;
    let mine: Vec<&Raw> = got.iter().filter(|r| r.key == physical("orders")).collect();
    assert_eq!(mine.len(), 1, "{got:?}");
    for h in [
        header::VERSION,
        header::REQUEST_ID,
        header::TENANT_ID,
        header::LOGICAL_NS,
        header::PHYSICAL_NS,
        header::REGION,
        header::ROUTE,
        header::METHOD,
        header::CAPTURED_AT,
        header::STATUS,
        header::CONTENT_TYPE,
    ] {
        assert!(mine[0].header(h).is_some(), "{h}: {:?}", mine[0]);
    }
    let rec = mine[0].decode();
    let m = &rec.meta;
    assert_eq!(m.tenant.as_str(), TENANT);
    assert_eq!(m.logical.as_str(), "orders");
    assert_eq!(m.physical.as_str(), physical("orders"));
    assert_eq!(m.region.as_str(), "b");
    assert_eq!((m.route, m.method.as_str()), (Route::Write, "POST"));
    assert_eq!(m.status, Some(200));
    assert_eq!(m.content_type.as_deref(), Some("application/json"));
    assert!(m.claim_check.is_none() && m.dead_letter.is_none());
    assert!(!m.request_id.is_empty());
    let sent: Value = serde_json::from_slice(&rec.value).unwrap();
    assert_eq!(sent, body, "the client's body, without the key name");
    assert!(!rec.value.windows(8).any(|w| w == b"key_name"), "{sent}");
    let upstream = received(&s, &physical("orders")).await;
    assert_eq!(upstream[0]["body"]["encryption"], member(TENANT), "control");
}

/// A client's `x-request-id` never becomes the record's: two writes sending
/// the same one are both published, under ids Envoy chose.
#[tokio::test]
#[ignore = "docker: cargo xtask e2e capture"]
async fn a_client_request_id_is_never_the_records_id() {
    let (s, _slot) = capturing("cap-rid").await;
    for id in [1, 2] {
        let body = serde_json::to_vec(&json!({"upsert_rows": [{"id": id}]})).unwrap();
        let r = s
            .send_raw(
                &s.proxy,
                "/v2/namespaces/rid",
                Some(TENANT),
                &[("x-request-id", "client-chosen-1")],
                body,
            )
            .await;
        assert_eq!(r.status, 200, "{:?}", r.body);
    }
    let got = s.wait_records(TOPIC, &physical("rid"), 2).await;
    let rids: Vec<_> = got.iter().map(|r| r.decode().meta.request_id).collect();
    assert_ne!(rids[0], rids[1]);
    assert!(rids.iter().all(|r| r != "client-chosen-1"), "{rids:?}");
}

/// P09-AC2: writes turbopuffer refuses (a delete in a namespace that does
/// not exist, 404; an `upsert_condition` the mock refuses, 400) are counted
/// and never published.
#[tokio::test]
#[ignore = "docker: cargo xtask e2e capture"]
async fn p09_ac2_rejected_writes_are_not_published_and_are_counted() {
    let (s, _slot) = capturing("cap-ac2").await;
    assert_eq!(write(&s, "gone", &json!({"deletes": [1]})).await, 404);
    let cond = json!({"upsert_rows": [{"id": 1}], "upsert_condition": ["v", "Eq", 1]});
    assert_eq!(write(&s, "cond", &cond).await, 400);
    barrier(&s, "after").await;
    let got = s.records(TOPIC).await;
    assert!(
        got.iter()
            .all(|r| r.key != physical("gone") && r.key != physical("cond")),
        "{got:?}"
    );
    s.wait_metric("tpx_bridge_dropped_total{reason=\"status\"}", 2)
        .await;
    s.wait_metric(
        "tpx_bridge_outcomes_total{route=\"write\",class=\"other\"}",
        2,
    )
    .await;
}

/// P09-AC3: no record, on either topic, holds the upstream key, the client
/// token or a `source_api_key`, in any header or the value.
#[tokio::test]
#[ignore = "docker: cargo xtask e2e capture"]
async fn p09_ac3_no_record_holds_a_credential() {
    let (s, _slot) = capturing("cap-ac3").await;
    assert_eq!(
        write(&s, "orders", &json!({"upsert_rows": [{"id": 1}]})).await,
        200
    );
    let copy = json!({"copy_from_namespace":
        {"source_namespace": "orders", "source_api_key": SOURCE_KEY}});
    assert_eq!(write(&s, "copy", &copy).await, 200);
    let del = s
        .call("DELETE", "/v2/namespaces/copy", Some(TENANT), None)
        .await;
    assert_eq!(del.status, 200, "{:?}", del.body);
    let copied = s.wait_records(TOPIC, &physical("copy"), 2).await;
    let routes: Vec<_> = copied.iter().map(|r| r.decode().meta.route).collect();
    assert_eq!(routes, [Route::Write, Route::DeleteNamespace]);
    assert!(
        !copied[0].value.contains("source_api_key"),
        "{:?}",
        copied[0]
    );
    let mut all = s.records(TOPIC).await;
    all.extend(s.records(DLQ).await);
    assert!(all.len() >= 3);
    scan(&all).unwrap();
    // P12: no component of the capture path logs a secret either. Each log
    // is checked for its component's startup line first, so a log that
    // was never captured cannot pass the scan.
    let (brain, bridge, resolver) = (
        s.brain_logs().await,
        s.bridge().logs().await.unwrap(),
        s.resolver.logs().await.unwrap(),
    );
    for (name, log, marker) in [
        ("envoy", &brain, "starting main dispatch loop"),
        ("bridge", &bridge, "tpx-bridge: capture streams on"),
        ("resolver", &resolver, "tpx-mock-resolver: resolving on"),
    ] {
        assert!(
            log.contains(marker),
            "the {name} log was not captured:\n{log}"
        );
    }
    let logs = format!("{brain}\n{bridge}\n{resolver}");
    tpx_testkit::assert_absent("capture path logs", &logs, &stack::capture::SECRETS).unwrap();
}

/// The AC3 scan's positive control: it fails on a record carrying the
/// upstream key in an `authorization` header, and on one carrying it in
/// the value, then passes on the bridge's own records.
#[tokio::test]
#[ignore = "docker: cargo xtask e2e capture"]
async fn prove_the_credential_scan_finds_a_leaked_header() {
    let (s, _slot) = capturing("cap-prove").await;
    let rp = s.redpanda.as_ref().unwrap();
    let produce = |args: String| async move {
        rp.exec(&["sh", "-c", &args]).await.unwrap();
    };
    produce("rpk topic create tpx.prove".to_owned()).await;
    produce(format!(
        "echo '{{}}' | rpk topic produce tpx.prove -k t_x__h -H 'authorization:Bearer {UPSTREAM_KEY}'"
    ))
    .await;
    produce(format!(
        "echo '{{\"token\":\"{CLIENT_TOKEN}\"}}' | rpk topic produce tpx.prove -k t_x__v"
    ))
    .await;
    let leaked = s.wait_records("tpx.prove", "t_x__h", 1).await;
    assert!(scan(&leaked).is_err(), "the header scan proves nothing");
    let leaked = s.wait_records("tpx.prove", "t_x__v", 1).await;
    assert!(scan(&leaked).is_err(), "the value scan proves nothing");
    barrier(&s, "real").await;
    scan(&s.records(TOPIC).await).unwrap();
}

/// P09-AC4: 1,000 sequential writes to one namespace come out in order.
#[tokio::test]
#[ignore = "docker: cargo xtask e2e capture"]
async fn p09_ac4_a_thousand_sequential_writes_keep_their_order() {
    let (s, _slot) = capturing("cap-ac4").await;
    for i in 0..1_000 {
        let st = write(&s, "seq", &json!({"upsert_rows": [{"id": i}]})).await;
        assert_eq!(st, 200, "write {i}");
    }
    let got = s.wait_records(TOPIC, &physical("seq"), 1_000).await;
    assert_eq!(ids(&got), (0..1_000).collect::<Vec<u64>>());
}

/// P09-AC5: with Redpanda cut off, writes are spooled and never
/// acknowledged; the bridge is killed and started again with Redpanda back,
/// and every record is published once, in order.
#[tokio::test]
#[ignore = "docker: cargo xtask e2e capture"]
async fn p09_ac5_a_killed_bridge_publishes_its_spool_after_restart() {
    let (s, _slot) = capturing("cap-ac5").await;
    // The bridge has reached the broker once before it goes.
    barrier(&s, "warm").await;
    let rp = s.redpanda.as_ref().unwrap();
    rp.disconnect().await.unwrap();
    for i in 0..20 {
        let st = write(&s, "crash", &json!({"upsert_rows": [{"id": i}]})).await;
        assert_eq!(st, 200, "write {i}");
    }
    s.wait_metric("tpx_bridge_unacked", 20).await;
    assert_eq!(
        s.bridge_metric("tpx_bridge_published_total{route=\"write\"}")
            .await,
        1,
        "only the warm-up reached Kafka"
    );
    s.bridge().kill().await.unwrap();
    rp.reconnect().await.unwrap();
    s.bridge().restart().await.unwrap();
    let got = s.wait_records(TOPIC, &physical("crash"), 20).await;
    assert_eq!(ids(&got), (0..20).collect::<Vec<u64>>());
    s.wait_metric("tpx_bridge_unacked", 0).await;
    let again: Vec<Raw> = s
        .records(TOPIC)
        .await
        .into_iter()
        .filter(|r| r.key == physical("crash"))
        .collect();
    assert_eq!(again.len(), 20, "published once");
}

/// P09-AC6: a 20 MiB write's record carries a claim check whose object is
/// the body as forwarded, by SHA-256.
#[tokio::test]
#[ignore = "docker: cargo xtask e2e capture"]
async fn p09_ac6_a_20_mib_write_is_claim_checked() {
    let (s, _slot) = capturing("cap-ac6").await;
    let blob = "x".repeat(20 << 20);
    let body = serde_json::to_vec(&json!({"upsert_rows": [{"id": 1, "blob": blob}]})).unwrap();
    let r = s
        .send_raw(&s.proxy, "/v2/namespaces/big", Some(TENANT), &[], body)
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    let got = s.wait_records(TOPIC, &physical("big"), 1).await;
    let rec = got[0].decode();
    assert!(rec.value.is_empty());
    let check = rec.meta.claim_check.unwrap();
    let path = check
        .url
        .strip_prefix("file://")
        .unwrap_or_else(|| panic!("{}", check.url));
    assert!(path.starts_with("/var/lib/tpx-bridge/"), "{path}");
    let addr = s.bridge().internal_addr();
    let container = addr.split(':').next().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("object");
    let cp = std::process::Command::new("docker")
        .args(["cp", &format!("{container}:{path}")])
        .arg(&out)
        .status()
        .unwrap();
    assert!(cp.success());
    let object = std::fs::read(&out).unwrap();
    assert_eq!(Sha256::digest(&object).as_slice(), check.sha256.as_slice());
    assert!(object.len() > 20 << 20);
    let sent: Value = serde_json::from_slice(&object).unwrap();
    assert!(
        sent.get("encryption").is_none(),
        "no key name in the object"
    );
}

/// P09-AC7: the same small write through the capturing listener and the
/// listener without capture, back to back each round in alternating order;
/// the gate judges the median per-round difference against
/// `CAPTURE_ADDED_P50_US`. It runs with no other stack up: every component
/// shares this host's cores, and the bridge and Redpanda working on the
/// capturing leg's records is part of what it measures, but another test's
/// load is not. Writes `target/perf/capture.json`.
///
/// P13-AC8: the same measurement on the capture-stream path (ADR 0031).
#[tokio::test]
#[ignore = "docker: cargo xtask e2e capture"]
async fn p09_ac7_capture_adds_under_the_budget_to_a_write() {
    const N: usize = 1_000;
    let (s, _slots) = capturing_alone("cap-ac7").await;
    let nocapture = s.nocapture.clone().unwrap();
    let legs = [("capture", s.proxy.clone()), ("nocapture", nocapture)];
    let clients = [reqwest::Client::new(), reqwest::Client::new()];
    let body =
        serde_json::to_vec(&json!({"upsert_rows": [{"id": 1, "v": "x".repeat(1024)}]})).unwrap();
    let mut samples = [Vec::with_capacity(N), Vec::with_capacity(N)];
    for round in 0..N + 20 {
        for k in 0..2 {
            let i = if round % 2 == 0 { k } else { 1 - k };
            let t = Instant::now();
            let r = clients[i]
                .post(format!("{}/v2/namespaces/lat", legs[i].1))
                .bearer_auth(CLIENT_TOKEN)
                .header("x-tenant", TENANT)
                .header("content-type", "application/json")
                .body(body.clone())
                .send()
                .await
                .unwrap();
            assert_eq!(r.status(), 200);
            r.bytes().await.unwrap();
            if round >= 20 {
                samples[i].push(t.elapsed().as_micros().cast_signed());
            }
        }
    }
    let mut added: Vec<i128> = (0..N).map(|r| samples[0][r] - samples[1][r]).collect();
    added.sort_unstable();
    let mut out = serde_json::Map::new();
    out.insert(
        "paired_added_p50_us".into(),
        json!(i64::try_from(added[N / 2]).unwrap()),
    );
    for (i, (name, _)) in legs.iter().enumerate() {
        samples[i].sort_unstable();
        out.insert(
            (*name).to_owned(),
            json!({"p50_us": i64::try_from(samples[i][N / 2]).unwrap()}),
        );
    }
    out.insert("samples".into(), json!(N));
    // Every captured write was published: the mirror did its work.
    s.wait_records(TOPIC, &physical("lat"), N + 20).await;
    let text = serde_json::to_string_pretty(&out).unwrap();
    eprintln!("capture: {text}");
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/perf");
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(format!("{dir}/capture.json"), text).unwrap();
}

/// P09-AC8: a capture stream whose outcome never arrives goes to the
/// dead-letter topic as `no_outcome` once the join timeout passes. A P09
/// mirror, which nothing would give an outcome, is refused (P13.9).
#[tokio::test]
#[ignore = "docker: cargo xtask e2e capture"]
async fn p09_ac8_a_mirror_without_outcome_is_dead_lettered() {
    let (s, _slot) = capturing("cap-ac8").await;
    let phys = physical("lost");
    let bridge = s.bridge().url().await.unwrap();
    let send = |capture: bool| {
        let r = reqwest::Client::new()
            .post(format!("{bridge}/v2/namespaces/{phys}"))
            .header("x-tpx-capture", if capture { "1" } else { "0" });
        orphan(r, &phys)
    };
    assert_eq!(send(false).send().await.unwrap().status(), 400);
    // Straight to the bridge, with no trailers: no status ever comes.
    let r = send(true).send().await.unwrap();
    assert_eq!(r.status(), 200);
    drop(r.bytes().await);
    let got = s.wait_records(DLQ, &phys, 1).await;
    let m = got[0].decode().meta;
    assert_eq!(m.dead_letter, Some(DeadLetterReason::NoOutcome));
    assert_eq!((m.request_id.as_str(), m.status), ("orphan-1", None));
    s.wait_metric("tpx_bridge_dead_letters_total{reason=\"no_outcome\"}", 1)
        .await;
    assert!(s.records(TOPIC).await.iter().all(|r| r.key != phys));
}

/// The identity headers of the orphaned write `p09_ac8` sends.
fn orphan(r: reqwest::RequestBuilder, phys: &str) -> reqwest::RequestBuilder {
    r.header("x-request-id", "orphan-1")
        .header("x-tpx-tenant", TENANT)
        .header("x-tpx-logical-ns", "lost")
        .header("x-tpx-physical-ns", phys)
        .header("x-tpx-cluster", "b")
        .header("x-tpx-route", "write")
        .header("content-type", "application/json")
        .body(r#"{"upsert_rows":[{"id":1}]}"#)
}
