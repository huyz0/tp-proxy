//! The whole pipeline in tier 1: `Bridge::start` with `InMemoryProducer`,
//! an in-memory claim store, a temporary spool and `FakeClock`, fed through
//! the real receivers over in-memory streams. Tokio's clock is paused, so
//! the waits below are virtual.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use envoy_types::pb::envoy::data::accesslog::v3::{
    HttpAccessLogEntry, HttpRequestProperties, HttpResponseProperties,
};
use envoy_types::pb::envoy::service::accesslog::v3::StreamAccessLogsMessage;
use envoy_types::pb::envoy::service::accesslog::v3::stream_access_logs_message::{
    HttpAccessLogEntries, LogEntries,
};
use envoy_types::pb::google::protobuf::UInt32Value;
use http_body_util::Full;
use hyper::Request;
use object_store::memory::InMemory;
use tpx_core::FakeClock;
use tpx_core::capture::{CaptureRecord, DeadLetterReason, ProduceError, Topic};
use tpx_testkit::InMemoryProducer;

use crate::claim::ClaimStore;
use crate::config::Config;
use crate::mirror::{CLUSTER, LOGICAL, PHYSICAL, REQUEST_ID, ROUTE, TENANT};
use crate::server::Bridge;

struct Rig {
    bridge: Bridge,
    kafka: InMemoryProducer,
    clock: Arc<FakeClock>,
    claims: ClaimStore,
    _dir: tempfile::TempDir,
}

fn config(dir: &std::path::Path) -> Config {
    Config {
        spool_dir: dir.join("spool"),
        inline_cap_bytes: 64,
        join_timeout_ms: 1_000,
        ..Config::default()
    }
}

fn rig_with(dir: tempfile::TempDir, kafka: InMemoryProducer) -> Rig {
    let clock = Arc::new(FakeClock::new());
    let claims = ClaimStore::with_store(Arc::new(InMemory::new()), "s3://caps/".into(), "");
    let bridge = Bridge::start(
        &config(dir.path()),
        Arc::new(kafka.clone()),
        claims.clone(),
        clock.clone(),
    )
    .unwrap();
    Rig {
        bridge,
        kafka,
        clock,
        claims,
        _dir: dir,
    }
}

fn rig() -> Rig {
    rig_with(tempfile::tempdir().unwrap(), InMemoryProducer::new())
}

fn mirror(id: &str, ns: &str, body: &'static [u8]) -> Request<Full<Bytes>> {
    Request::post(format!("/v2/namespaces/t_acme__{ns}"))
        .header(REQUEST_ID, id)
        .header(TENANT, "acme")
        .header(LOGICAL, ns)
        .header(PHYSICAL, format!("t_acme__{ns}"))
        .header(CLUSTER, "b")
        .header(ROUTE, "write")
        .header("content-type", "application/json")
        .header("authorization", "Bearer tpuf-upstream-key-7f3a")
        .body(Full::new(Bytes::from_static(body)))
        .unwrap()
}

fn entry(id: &str, status: u32) -> HttpAccessLogEntry {
    HttpAccessLogEntry {
        request: Some(HttpRequestProperties {
            request_id: id.into(),
            request_headers: [(ROUTE.to_owned(), "write".to_owned())].into(),
            ..Default::default()
        }),
        response: Some(HttpResponseProperties {
            response_code: Some(UInt32Value { value: status }),
            ..Default::default()
        }),
        ..Default::default()
    }
}

fn log(entries: Vec<HttpAccessLogEntry>) -> StreamAccessLogsMessage {
    StreamAccessLogsMessage {
        identifier: None,
        log_entries: Some(LogEntries::HttpLogs(HttpAccessLogEntries {
            log_entry: entries,
        })),
    }
}

impl Rig {
    async fn write(&self, id: &str, ns: &str, body: &'static [u8], status: u32) {
        let r = self.bridge.mirrors.handle(mirror(id, ns, body)).await;
        assert_eq!(r.status(), 200);
        self.bridge
            .access_logs
            .take(&log(vec![entry(id, status)]))
            .await
            .unwrap();
    }

    async fn until(&self, what: &str, f: impl Fn(&Self) -> bool) {
        for _ in 0..1_000 {
            if f(self) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("timed out waiting for {what}");
    }

    fn ids(&self, t: Topic) -> Vec<String> {
        self.kafka
            .records(t)
            .into_iter()
            .map(|r| r.meta.request_id)
            .collect()
    }

    fn metric(&self, name: &str, labels: &[(&str, &str)]) -> u64 {
        self.bridge.shared.metrics.get(name, labels)
    }
}

#[tokio::test(start_paused = true)]
async fn a_successful_write_is_published_once_with_its_body() {
    let r = rig();
    r.write("a", "orders", br#"{"upsert_rows":[]}"#, 200).await;
    r.until("a record", |r| !r.ids(Topic::Mutations).is_empty())
        .await;
    let got: Vec<CaptureRecord> = r.kafka.records(Topic::Mutations);
    assert_eq!(got.len(), 1);
    let m = &got[0].meta;
    assert_eq!((got[0].key(), m.status), ("t_acme__orders", Some(200)));
    assert_eq!(got[0].value, br#"{"upsert_rows":[]}"#);
    assert_eq!(
        r.metric("tpx_bridge_published_total", &[("route", "write")]),
        1
    );
    assert_eq!(
        r.metric(
            "tpx_bridge_outcomes_total",
            &[("route", "write"), ("class", "2xx")]
        ),
        1
    );
    for (k, v) in got[0].headers() {
        assert!(!v.contains("tpuf-upstream-key"), "{k}");
    }
}

#[tokio::test(start_paused = true)]
async fn a_rejected_write_is_counted_and_never_published() {
    let r = rig();
    r.write("a", "orders", b"{}", 429).await;
    r.write("b", "orders", b"{}", 200).await;
    r.until("b", |r| r.ids(Topic::Mutations) == ["b"]).await;
    assert_eq!(
        r.metric("tpx_bridge_dropped_total", &[("reason", "status")]),
        1
    );
    assert_eq!(
        r.metric(
            "tpx_bridge_outcomes_total",
            &[("route", "write"), ("class", "other")]
        ),
        1
    );
}

/// A mirror whose handler is dropped before the join answers it never
/// holds its namespace: the join learns at once that nobody will finish it.
#[tokio::test(start_paused = true)]
async fn a_mirror_dropped_before_the_join_answers_does_not_block_its_namespace() {
    let r = rig();
    drop(r.bridge.mirrors.handle(mirror("gone", "orders", b"{}")));
    r.bridge
        .access_logs
        .take(&log(vec![entry("gone", 200)]))
        .await
        .unwrap();
    r.write("b", "orders", b"{}", 200).await;
    r.until("b", |r| r.ids(Topic::Mutations) == ["b"]).await;
    assert_eq!(
        r.metric(
            "tpx_bridge_dropped_total",
            &[("reason", "mirror_incomplete")]
        ),
        1
    );
}

#[tokio::test(start_paused = true)]
async fn writes_to_one_namespace_publish_in_order() {
    let r = rig();
    // Mirrors first, outcomes in reverse: records still leave in mirror order.
    for id in ["a", "b", "c", "d"] {
        r.bridge.mirrors.handle(mirror(id, "orders", b"{}")).await;
    }
    let entries = ["d", "c", "b", "a"].map(|id| entry(id, 200)).to_vec();
    r.bridge.access_logs.take(&log(entries)).await.unwrap();
    r.until("four", |r| r.ids(Topic::Mutations).len() == 4)
        .await;
    assert_eq!(r.ids(Topic::Mutations), ["a", "b", "c", "d"]);
}

#[tokio::test(start_paused = true)]
async fn a_mirror_without_outcome_is_dead_lettered_after_the_timeout() {
    let r = rig();
    r.bridge.mirrors.handle(mirror("a", "orders", b"{}")).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(r.kafka.records(Topic::DeadLetter).is_empty());
    r.clock.advance(Duration::from_secs(1));
    r.until("a dead letter", |r| !r.ids(Topic::DeadLetter).is_empty())
        .await;
    let dl = &r.kafka.records(Topic::DeadLetter)[0];
    assert_eq!(dl.meta.dead_letter, Some(DeadLetterReason::NoOutcome));
    assert_eq!(dl.meta.status, None);
    assert_eq!(
        r.metric("tpx_bridge_dead_letters_total", &[("reason", "no_outcome")]),
        1
    );
}

#[tokio::test(start_paused = true)]
async fn a_large_body_is_claim_checked() {
    let r = rig();
    let body: &'static [u8] = &[b'x'; 100];
    r.write("a", "orders", body, 200).await;
    r.until("a record", |r| !r.ids(Topic::Mutations).is_empty())
        .await;
    let rec = &r.kafka.records(Topic::Mutations)[0];
    assert!(rec.value.is_empty());
    let c = rec.meta.claim_check.clone().unwrap();
    assert_eq!(r.claims.get(&c.url).await.unwrap(), body);
}

#[tokio::test(start_paused = true)]
async fn a_large_body_of_a_failed_write_is_deleted_from_the_store() {
    use sha2::Digest as _;
    let r = rig();
    let body: &'static [u8] = &[b'y'; 100];
    let url = format!(
        "s3://caps/t_acme__orders/{}",
        crate::claim::hex(&sha2::Sha256::digest(body))
    );
    let _ = r.bridge.mirrors.handle(mirror("f", "orders", body)).await;
    // Streamed in before the outcome is known.
    assert_eq!(r.claims.get(&url).await.unwrap(), body);
    r.bridge
        .access_logs
        .take(&log(vec![entry("f", 500)]))
        .await
        .unwrap();
    for _ in 0..1_000 {
        if r.claims.get(&url).await.is_err() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the failed write's body is still stored");
}

#[tokio::test(start_paused = true)]
async fn a_success_without_mirror_is_a_gap() {
    let r = rig();
    r.bridge
        .access_logs
        .take(&log(vec![entry("lost", 200)]))
        .await
        .unwrap();
    // Let the join take the outcome at the current time first.
    tokio::time::sleep(Duration::from_millis(300)).await;
    r.clock.advance(Duration::from_secs(2));
    r.until("a gap", |r| {
        r.metric("tpx_bridge_gap_total", &[("route", "write")]) == 1
    })
    .await;
    assert_eq!(r.bridge.shared.metrics.gauge("tpx_bridge_gap_alert"), 1);
}

#[tokio::test(start_paused = true)]
async fn a_restart_publishes_what_was_spooled_and_not_acknowledged() {
    let dir = tempfile::tempdir().unwrap();
    let kafka = InMemoryProducer::new();
    kafka.hold();
    let spool_dir = dir.path().to_owned();
    let r = rig_with(dir, kafka.clone());
    r.write("a", "orders", b"{}", 200).await;
    r.write("b", "orders", b"{}", 200).await;
    r.until("both queued", |r| r.kafka.held() == 2).await;
    assert_eq!(r.bridge.shared.metrics.gauge("tpx_bridge_unacked"), 2);
    // The bridge dies before Kafka answers.
    for t in &r.bridge.tasks {
        t.abort();
    }
    kafka.lose_held();
    kafka.release();
    let Rig { _dir: dir, .. } = r;
    let again = rig_with(dir, kafka.clone());
    assert!(spool_dir.exists());
    again
        .until("both", |r| r.ids(Topic::Mutations).len() == 2)
        .await;
    assert_eq!(again.ids(Topic::Mutations), ["a", "b"]);
}

#[tokio::test(start_paused = true)]
async fn failed_sends_are_retried_and_rejected_records_skipped() {
    let r = rig();
    r.kafka.fail_enqueues(1, ProduceError::Full);
    r.write("a", "orders", b"{}", 200).await;
    r.until("a", |r| r.ids(Topic::Mutations) == ["a"]).await;

    r.kafka.fail_acks(Some(ProduceError::Failed("down".into())));
    r.write("b", "orders", b"{}", 200).await;
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(r.ids(Topic::Mutations), ["a"]);
    r.kafka.fail_acks(None);
    r.until("b", |r| r.ids(Topic::Mutations) == ["a", "b"])
        .await;

    r.kafka
        .fail_enqueues(1, ProduceError::Rejected("too large".into()));
    r.write("c", "orders", b"{}", 200).await;
    r.write("d", "orders", b"{}", 200).await;
    r.until("d", |r| r.ids(Topic::Mutations) == ["a", "b", "d"])
        .await;
    assert_eq!(
        r.metric("tpx_bridge_dropped_total", &[("reason", "rejected")]),
        1
    );
    // c was a successful write that will have no record.
    assert_eq!(r.metric("tpx_bridge_gap_total", &[("route", "write")]), 1);
}

#[test]
fn entries_without_an_id_or_a_captured_route_are_read_carefully() {
    assert_eq!(crate::als::outcome(&HttpAccessLogEntry::default()), None);
    let mut e = entry("a", 200);
    if let Some(req) = e.request.as_mut() {
        req.request_headers
            .insert(ROUTE.to_owned(), "query".to_owned());
    }
    e.response = None;
    let o = crate::als::outcome(&e).unwrap();
    assert_eq!((o.status, o.route), (0, None));
    let empty = StreamAccessLogsMessage {
        identifier: None,
        log_entries: None,
    };
    assert!(crate::als::outcomes(&empty).is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_capture_stream_is_acked_once_its_record_is_spooled() {
    use crate::capture::{ACK, CAPTURE, STATUS};
    use http_body_util::BodyExt as _;
    use hyper::body::Frame;
    let r = rig();
    let t = [(
        hyper::header::HeaderName::from_static(STATUS),
        "200".parse().unwrap(),
    )]
    .into_iter()
    .collect();
    let frames = [Frame::data(Bytes::from_static(b"{}")), Frame::trailers(t)];
    let body = futures_util::stream::iter(frames.map(Ok::<_, std::convert::Infallible>));
    let (mut parts, _) = mirror("c", "orders", b"").into_parts();
    parts.headers.insert(CAPTURE, "1".parse().unwrap());
    let req = Request::from_parts(parts, http_body_util::StreamBody::new(body));
    let answer = r.bridge.mirrors.handle(req).await.into_body();
    let trailers = answer.collect().await.unwrap().trailers().cloned();
    assert_eq!(trailers.unwrap()[ACK], "spooled");
    assert_eq!(r.bridge.shared.acks.waiting(), 0);
    r.until("the record", |r| r.ids(Topic::Mutations) == ["c"])
        .await;
}
