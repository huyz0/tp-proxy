//! The runner's failure paths: claim checks, bad records, rejections.

use std::collections::BTreeMap;
use std::sync::Arc;

use object_store::memory::InMemory;
use object_store::path::Path as ObjectPath;
use object_store::{ObjectStoreExt as _, PutPayload};
use serde_json::json;
use sha2::{Digest as _, Sha256};
use tpx_core::capture::{ClaimCheck, DeadLetterReason};

use super::run;
use super::tests::{Fake, ORDERS, USERS, go, job, rec};
use crate::claim::StoreClaims;
use crate::outcome::{Failure, Stopped, Verdict};
use crate::record::Polled;
use crate::record::tests::{meta, polled};
use crate::source::{MemorySource, SourceError};

async fn claims_with(body: &[u8]) -> StoreClaims {
    let m = InMemory::new();
    m.put(
        &ObjectPath::from("t_acme__orders/obj"),
        PutPayload::from(body.to_vec()),
    )
    .await
    .unwrap();
    StoreClaims::new(Arc::new(m), "s3://caps/")
}

fn claimed(id: u64, captured: &[u8]) -> Polled {
    let mut m = meta("acme", "orders");
    m.request_id = format!("claimed-{id}");
    m.claim_check = Some(ClaimCheck {
        url: "s3://caps/t_acme__orders/obj".into(),
        sha256: Sha256::digest(captured).into(),
    });
    polled(m, b"")
}

/// P10-AC4: a claim-checked object that fails its SHA-256 fails the
/// record, and the job stops there; a restart stops on it again.
#[tokio::test]
async fn p10_ac4_a_claim_check_failing_its_sha256_stops_the_job() {
    let stored = br#"{"upsert_rows":[{"id":1000}]}"#;
    let claims = claims_with(b"tampered").await;
    let mut src = MemorySource::default();
    src.push(rec("orders", 0));
    src.push(claimed(1, stored));
    src.push(rec("orders", 2));
    let t = Fake::default();
    let j = job(&json!({}));
    let mut out = Vec::new();
    let s = run(&j, &mut src, &t, &claims, &mut out, std::future::pending()).await;
    assert_eq!((s.applied, s.failed, s.stopped), (1, 1, Stopped::Failure));
    assert_eq!(out[1].verdict, Verdict::Failed(Failure::ClaimMismatch));
    assert_eq!(t.ids(ORDERS), [0], "nothing after the failed record");
    assert_eq!(src.committed[&0], 1, "the failed record stays uncommitted");
    // A good object is replayed whole.
    let claims = claims_with(stored).await;
    src.restart();
    let s = run(
        &j,
        &mut src,
        &t,
        &claims,
        &mut Vec::new(),
        std::future::pending(),
    )
    .await;
    assert_eq!((s.applied, s.stopped), (2, Stopped::End));
    assert_eq!(t.ids(ORDERS), [0, 1000, 2]);
}

/// P10-AC4: with `on_failure: skip` the record is reported failed and the
/// job goes on past it.
#[tokio::test]
async fn p10_ac4_a_claim_check_failing_its_sha256_is_skipped_when_configured() {
    let claims = claims_with(b"tampered").await;
    let mut src = MemorySource::default();
    src.push(rec("orders", 0));
    src.push(claimed(1, b"captured"));
    src.push(rec("orders", 2));
    let t = Fake::default();
    let mut out = Vec::new();
    let s = run(
        &job(&json!({"on_failure": "skip"})),
        &mut src,
        &t,
        &claims,
        &mut out,
        std::future::pending(),
    )
    .await;
    assert_eq!((s.applied, s.failed, s.stopped), (2, 1, Stopped::End));
    assert_eq!(t.ids(ORDERS), [0, 2]);
    assert_eq!(src.committed[&0], 3);
    let unreadable = claims_with(b"x").await;
    let mut src = MemorySource::default();
    let mut gone = claimed(5, b"x");
    gone.headers.iter_mut().for_each(|(k, v)| {
        if k == "claim-check" {
            *v = b"s3://caps/missing".to_vec();
        }
    });
    src.push(gone);
    let mut out = Vec::new();
    run(
        &job(&json!({"on_failure": "skip"})),
        &mut src,
        &t,
        &unreadable,
        &mut out,
        std::future::pending(),
    )
    .await;
    assert_eq!(out[0].verdict, Verdict::Failed(Failure::ClaimUnreadable));
}

#[tokio::test]
async fn duplicates_copies_and_bad_records_are_reported() {
    let mut src = MemorySource::default();
    src.push(rec("orders", 1));
    src.push(rec("orders", 1)); // the bridge published it twice
    let mut copy = meta("acme", "orders");
    copy.request_id = "copy".into();
    src.push(polled(copy, br#"{"copy_from_namespace":"t_acme__base"}"#));
    let mut bad = meta("acme", "orders");
    bad.request_id = "bad".into();
    src.push(polled(bad, b"not json"));
    let mut dl = meta("acme", "orders");
    dl.request_id = "dl".into();
    dl.status = None;
    dl.dead_letter = Some(DeadLetterReason::NoOutcome);
    src.push(polled(dl, b"{}"));
    let mut v2 = rec("orders", 9);
    v2.headers[0].1 = b"2".to_vec();
    src.push(v2);
    let t = Fake::default();
    let (s, out) = go(&job(&json!({"on_failure": "skip"})), &mut src, &t).await;
    let reasons: Vec<&str> = out
        .iter()
        .map(|o| match &o.verdict {
            Verdict::Applied { .. } => "applied",
            Verdict::Skipped(k) => k.as_str(),
            Verdict::Failed(f) => f.as_str(),
        })
        .collect();
    for r in [
        "applied",
        "duplicate",
        "depends_on_source",
        "invalid_body",
        "not_replayable",
        "undecodable",
    ] {
        assert!(reasons.contains(&r), "{r} in {reasons:?}");
    }
    assert_eq!((s.applied, s.skipped, s.failed), (1, 2, 3));
    assert!(
        out.iter().any(|o| o.request_id.is_none()),
        "an undecodable record has no id"
    );
}

#[tokio::test]
async fn rejected_and_exhausted_writes_fail_with_their_status() {
    let mut src = MemorySource::default();
    src.push(rec("orders", 1));
    src.push(rec("users", 2));
    let t = Fake::default();
    t.status.lock().unwrap().insert(ORDERS.into(), 400);
    t.status.lock().unwrap().insert(USERS.into(), 503);
    *t.reply_body.lock().unwrap() = Some(format!(r#"{{"error":"{}"}}"#, "é".repeat(200)));
    let (s, out) = go(&job(&json!({"on_failure": "skip"})), &mut src, &t).await;
    assert_eq!(s.failed, 2);
    for o in &out {
        match &o.verdict {
            Verdict::Failed(Failure::Rejected { status: 400, error }) => {
                assert!(error.len() <= 256 && error.starts_with('é'), "{error}");
            }
            Verdict::Failed(Failure::RetriesExhausted { status: Some(503) }) => {}
            v => panic!("{v:?}"),
        }
    }
}

#[tokio::test]
async fn a_conditional_write_reports_what_it_did_on_the_target() {
    let mut src = MemorySource::default();
    let mut m = meta("acme", "orders");
    m.request_id = "c".into();
    src.push(polled(
        m,
        br#"{"upsert_rows":[{"id":1}],"upsert_condition":["v","Lt",2]}"#,
    ));
    let t = Fake::default();
    *t.reply_body.lock().unwrap() =
        Some(r#"{"rows_affected":0,"rows_upserted":0,"status":"OK"}"#.into());
    let (s, out) = go(&job(&json!({})), &mut src, &t).await;
    assert_eq!(s.conditional, 1);
    let Verdict::Applied {
        conditional, rows, ..
    } = &out[0].verdict
    else {
        panic!()
    };
    assert_eq!(conditional, &["upsert_condition"]);
    assert_eq!(
        rows,
        &BTreeMap::from([("rows_affected".into(), 0), ("rows_upserted".into(), 0)])
    );
}

#[tokio::test]
async fn a_source_error_stops_the_run_and_is_reported() {
    let mut src = MemorySource::default();
    src.fail_next = Some(SourceError("broker gone".into()));
    let (s, _) = go(&job(&json!({})), &mut src, &Fake::default()).await;
    assert_eq!(s.stopped, Stopped::Failure);
    assert_eq!(s.error.as_deref(), Some("kafka: broker gone"));
}
