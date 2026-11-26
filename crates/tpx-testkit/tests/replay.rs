//! The `replay` Docker tier (P10): writes are captured by the bridge into
//! Redpanda, then the replay image re-sends them through the same Envoy
//! under another identity. Run by `cargo xtask e2e replay`, which builds
//! the images first.

// A timestamp start needs the wall clock.
#![allow(clippy::disallowed_methods)]
// Helpers outside test bodies may unwrap too: a failure is a failed test.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod stack;

use std::fmt::Write as _;
use std::time::{Duration, SystemTime};

use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use stack::capture::{Raw, TOPIC};
use stack::replay::{
    OFFSETS_FILE, REPORT, SOURCE, TARGET, TOKEN_FILE, end_offsets, job, physical_of, replayer,
    replayer_with, replaying, report, rows, run, summaries, upsert, writes_to,
};
use stack::writes::{key, member};
use stack::{CLIENT_TOKEN, UPSTREAM_KEY};
use tpx_core::capture::rfc3339_millis;
use tpx_testkit::assert_absent;

/// P10-AC1, P10-AC2 and P10-AC6 on one stack: 500 captured writes to
/// `acme/orders` replayed to `globex/orders_copy`.
///
/// P10-AC1: both namespaces query the same rows through the proxy.
/// P10-AC2: the target's metadata names globex's key and context, and
/// nothing sent for the target carries acme's key.
/// P10-AC6: the job's config, token file, report and logs hold no
/// turbopuffer key, with a positive control.
#[tokio::test]
#[ignore = "docker: cargo xtask e2e replay"]
async fn p10_ac1_a_replayed_namespace_queries_the_same_rows() {
    let (s, _slot) = replaying("rp-ac1").await;
    // Rows are overwritten, so a replay out of order would differ.
    for i in 0..500u64 {
        upsert(&s, SOURCE, "orders", i % 300, &format!("w{i}")).await;
    }
    s.wait_records(TOPIC, &physical_of(SOURCE, "orders"), 500)
        .await;
    let config = job(
        &s,
        "ac1",
        SOURCE,
        TARGET,
        &json!({"orders": "orders_copy"}),
        &json!({}),
    );
    let r = replayer(&s, &config).await;
    let (code, logs) = run(&r).await;
    assert_eq!(code, 0, "{logs}");
    let lines = report(&r).await;
    let summary = &summaries(&lines)[0];
    assert_eq!(summary["applied"], 500, "{summary}");
    assert_eq!(summary["failed"], 0, "{summary}");

    let source = rows(&s, SOURCE, "orders").await;
    let target = rows(&s, TARGET, "orders_copy").await;
    assert_eq!(source.len(), 300);
    assert_eq!(target, source, "the same rows");

    p10_ac2_the_target_gets_its_own_key_and_context(&s).await;
    p10_ac6_the_replayer_holds_no_turbopuffer_key(&r, &config, &logs).await;
}

/// P10-AC2, on the stack AC1 replayed into.
async fn p10_ac2_the_target_gets_its_own_key_and_context(s: &stack::Stack) {
    let m = s
        .call(
            "GET",
            "/v2/namespaces/orders_copy/metadata",
            Some(TARGET),
            None,
        )
        .await;
    assert_eq!(m.status, 200, "{:?}", m.body);
    assert_eq!(m.body["encryption"], member(TARGET), "K2 and C2");
    let sent = writes_to(s, &physical_of(TARGET, "orders_copy")).await;
    assert_eq!(sent.len(), 500);
    for w in &sent {
        assert_eq!(w["body"]["encryption"], member(TARGET));
        assert!(
            !w.to_string().contains(&key(SOURCE)),
            "K1 reached the target: {w}"
        );
    }
}

/// P10-AC6, on the job AC1 ran.
async fn p10_ac6_the_replayer_holds_no_turbopuffer_key(
    r: &tpx_testkit::Running,
    config: &Value,
    logs: &str,
) {
    let token = String::from_utf8(r.read_file(TOKEN_FILE).await.unwrap()).unwrap();
    let report = String::from_utf8(r.read_file(REPORT).await.unwrap()).unwrap();
    // What is scanned is real: the job's start line and a report of 500
    // outcomes and a summary.
    assert!(logs.contains("tpx-replay: job ac1"), "{logs}");
    assert_eq!(report.lines().count(), 501);
    let all = format!("{config}\n{token}\n{report}\n{logs}");
    // The positive control: the scan finds the key when it is there.
    assert!(assert_absent("control", &format!("{all}{UPSTREAM_KEY}"), &[UPSTREAM_KEY]).is_err());
    assert_absent("replayer", &all, &[UPSTREAM_KEY]).unwrap();
    // The client token is only in its own file.
    assert_absent(
        "replayer output",
        &format!("{config}\n{report}\n{logs}"),
        &[CLIENT_TOKEN],
    )
    .unwrap();
    assert!(token.contains(CLIENT_TOKEN));
}

/// P10-AC3: a job that stopped after 200 records, started again after 300
/// more, applies the 300 and nothing twice.
#[tokio::test]
#[ignore = "docker: cargo xtask e2e replay"]
async fn p10_ac3_a_stopped_replay_resumes_at_the_next_record() {
    let (s, _slot) = replaying("rp-ac3").await;
    for id in 0..200 {
        upsert(&s, SOURCE, "resume", id, "a").await;
    }
    s.wait_records(TOPIC, &physical_of(SOURCE, "resume"), 200)
        .await;
    let config = job(
        &s,
        "ac3",
        SOURCE,
        TARGET,
        &json!({"resume": "resumed"}),
        &json!({}),
    );
    let r = replayer(&s, &config).await;
    let (code, logs) = run(&r).await;
    assert_eq!(code, 0, "{logs}");
    for id in 200..500 {
        upsert(&s, SOURCE, "resume", id, "b").await;
    }
    s.wait_records(TOPIC, &physical_of(SOURCE, "resume"), 500)
        .await;
    let (code, logs) = run(&r).await;
    assert_eq!(code, 0, "{logs}");
    let lines = report(&r).await;
    let runs = summaries(&lines);
    assert_eq!(
        (runs[0]["applied"].as_u64(), runs[1]["applied"].as_u64()),
        (Some(200), Some(300))
    );
    // The first run's own writes are captured into the same partition, so
    // offsets do not say which source record is the 201st: its request id
    // does. One namespace is one lane, so outcomes are in source order.
    let source = s
        .wait_records(TOPIC, &physical_of(SOURCE, "resume"), 500)
        .await;
    let rid = |r: &Raw| {
        r.headers
            .iter()
            .find(|(k, _)| k == "request-id")
            .map(|(_, v)| v.clone())
            .unwrap()
    };
    let split = lines
        .iter()
        .position(|l| l.get("summary").is_some())
        .unwrap();
    assert_eq!(
        lines[split + 1]["request_id"].as_str(),
        Some(rid(&source[200]).as_str()),
        "it resumes at record 201"
    );
    let ids: Vec<u64> = writes_to(&s, &physical_of(TARGET, "resumed"))
        .await
        .iter()
        .map(|w| w["body"]["upsert_rows"][0]["id"].as_u64().unwrap())
        .collect();
    assert_eq!(ids, (0..500).collect::<Vec<_>>(), "each once, in order");
}

/// `rpk topic produce` with `headers`, run inside the Redpanda container.
async fn produce(s: &stack::Stack, key: &str, headers: &[(String, String)], value: &str) {
    let mut cmd = format!("printf '%s\\n' '{value}' | rpk topic produce {TOPIC} -k '{key}'");
    for (k, v) in headers {
        write!(cmd, " -H '{k}:{v}'").unwrap();
    }
    s.redpanda
        .as_ref()
        .unwrap()
        .exec(&["sh", "-c", &cmd])
        .await
        .unwrap();
}

/// P10-AC4: a claim-checked record whose object fails its SHA-256 is
/// reported failed and stops the job; with `on_failure: skip` the job goes
/// on past it. The good claim-checked record before it is read from the
/// bridge's volume and replayed whole.
#[tokio::test]
#[ignore = "docker: cargo xtask e2e replay"]
async fn p10_ac4_a_tampered_claim_check_stops_the_replay() {
    let (s, _slot) = replaying("rp-ac4").await;
    let blob = "x".repeat(8 << 10);
    let big = json!({"upsert_rows": [{"id": 1, "v": blob}]});
    let w = s
        .call("POST", "/v2/namespaces/claims", Some(SOURCE), Some(&big))
        .await;
    assert_eq!(w.status, 200);
    let got: Vec<Raw> = s
        .wait_records(TOPIC, &physical_of(SOURCE, "claims"), 1)
        .await;
    let rec = got[0].decode();
    assert!(rec.meta.claim_check.is_some(), "over the 4 KiB cap");
    // The same object under a digest it does not have, as a record whose
    // object was swapped would be.
    let forged: Vec<(String, String)> = got[0]
        .headers
        .iter()
        .map(|(k, v)| match k.as_str() {
            // Consumers dedupe by record id, then request id (P16).
            "request-id" | "record-id" => (k.clone(), "forged-1".to_owned()),
            "body-sha256" => (
                k.clone(),
                format!("{:x}", Sha256::digest(b"something else")),
            ),
            _ => (k.clone(), v.clone()),
        })
        .collect();
    // The value is ignored beside a claim check, but `rpk` produces nothing
    // from empty input or a line without its newline.
    produce(&s, &got[0].key, &forged, "{}").await;
    upsert(&s, SOURCE, "claims", 2, "after").await;
    s.wait_records(TOPIC, &physical_of(SOURCE, "claims"), 3)
        .await;

    let stop = job(
        &s,
        "ac4-stop",
        SOURCE,
        TARGET,
        &json!({"claims": "claims_copy"}),
        &json!({}),
    );
    let r = replayer(&s, &stop).await;
    let (code, logs) = run(&r).await;
    assert_eq!(code, 1, "{logs}");
    let lines = report(&r).await;
    assert_eq!(lines[0]["outcome"], "applied", "the good claim check");
    assert_eq!(lines[1]["reason"], "claim_check_mismatch");
    assert_eq!(summaries(&lines)[0]["stopped"], "failure");
    let sent = writes_to(&s, &physical_of(TARGET, "claims_copy")).await;
    assert_eq!(sent.len(), 1, "nothing after the failed record");
    assert_eq!(
        sent[0]["body"]["upsert_rows"][0]["v"],
        blob.as_str(),
        "replayed whole"
    );
    a_skipping_job_goes_past_the_tampered_record(&s).await;
}

/// P10-AC4, the other half: with `on_failure: skip` the job reports the
/// tampered record failed and applies the rest.
async fn a_skipping_job_goes_past_the_tampered_record(s: &stack::Stack) {
    let skip = job(
        s,
        "ac4-skip",
        SOURCE,
        TARGET,
        &json!({"claims": "claims_skip"}),
        &json!({"on_failure": "skip"}),
    );
    let r = replayer(s, &skip).await;
    let (code, logs) = run(&r).await;
    assert_eq!(code, 0, "{logs}");
    let summary = &summaries(&report(&r).await)[0];
    assert_eq!(
        (summary["applied"].as_u64(), summary["failed"].as_u64()),
        (Some(2), Some(1))
    );
}

/// The backfill recipe in `docs/product/replay.md`, within one tenant:
/// record the offsets, copy the namespace through the proxy, replay from
/// the offsets. The overlap is harmless, and the rebuilt namespace holds
/// every row.
#[tokio::test]
#[ignore = "docker: cargo xtask e2e replay"]
async fn the_backfill_recipe_rebuilds_a_namespace() {
    let (s, _slot) = replaying("rp-backfill").await;
    for id in 0..100 {
        upsert(&s, SOURCE, "base", id, "first").await;
    }
    s.wait_records(TOPIC, &physical_of(SOURCE, "base"), 100)
        .await;
    // 1. Record the topic's end offsets.
    let shape = job(
        &s,
        "backfill",
        SOURCE,
        SOURCE,
        &json!({"base": "rebuilt"}),
        &json!({}),
    );
    let offsets = end_offsets(&s, &shape).await;
    for id in 100..150 {
        upsert(&s, SOURCE, "base", id, "second").await;
    }
    // 2. Copy the source into the target under the target's identity.
    let copy = s
        .call(
            "POST",
            "/v2/namespaces/rebuilt",
            Some(SOURCE),
            Some(&json!({"copy_from_namespace": "base"})),
        )
        .await;
    assert_eq!(copy.status, 200, "{:?}", copy.body);
    for id in 150..175 {
        upsert(&s, SOURCE, "base", id, "third").await;
    }
    s.wait_records(TOPIC, &physical_of(SOURCE, "base"), 175)
        .await;
    // 3. Replay from the recorded offsets.
    let config = job(
        &s,
        "backfill",
        SOURCE,
        SOURCE,
        &json!({"base": "rebuilt"}),
        &json!({"start": {"offsets_file": OFFSETS_FILE}}),
    );
    let r = replayer_with(&s, &config, &[(OFFSETS_FILE, offsets.to_string())]).await;
    let (code, logs) = run(&r).await;
    assert_eq!(code, 0, "{logs}");
    let summary = &summaries(&report(&r).await)[0];
    assert_eq!(
        summary["applied"], 75,
        "only what followed the offsets: {summary}"
    );
    assert_eq!(
        rows(&s, SOURCE, "rebuilt").await,
        rows(&s, SOURCE, "base").await
    );
    assert_eq!(rows(&s, SOURCE, "rebuilt").await.len(), 175);
}

/// A job that begins at a time replays only what was captured after it.
/// Tier 1's mock cluster does not answer time lookups, so this is where a
/// timestamp start is checked against a broker.
#[tokio::test]
#[ignore = "docker: cargo xtask e2e replay"]
async fn a_job_begins_at_a_time() {
    let (s, _slot) = replaying("rp-timed").await;
    for id in 0..10 {
        upsert(&s, SOURCE, "base", id, "early").await;
    }
    s.wait_records(TOPIC, &physical_of(SOURCE, "base"), 10)
        .await;
    let at = SystemTime::now();
    tokio::time::sleep(Duration::from_millis(1100)).await;
    for id in 0..10 {
        upsert(&s, SOURCE, "timed", id, "late").await;
    }
    s.wait_records(TOPIC, &physical_of(SOURCE, "timed"), 10)
        .await;
    let timed = job(
        &s,
        "timed",
        SOURCE,
        TARGET,
        &json!({"timed": "timed_copy", "base": "base_copy"}),
        &json!({"start": {"timestamp": rfc3339_millis(at)}}),
    );
    let r = replayer(&s, &timed).await;
    let (code, logs) = run(&r).await;
    assert_eq!(code, 0, "{logs}");
    let summary = &summaries(&report(&r).await)[0];
    assert_eq!(
        summary["applied"], 10,
        "nothing of base, all of timed: {summary}"
    );
}
