//! The whole pipeline in tier 1: `Bridge::start` with `InMemoryProducer`,
//! an in-memory claim store, a temporary spool and `FakeClock`, fed capture
//! streams through the real receiver. A test that needs an outcome after
//! its body sends the stream's trailers later. Tokio's clock is paused, so
//! the waits below are virtual.

use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt as _, StreamBody};
use hyper::Request;
use hyper::body::{Body, Frame};
use object_store::memory::InMemory;
use tpx_core::FakeClock;
use tpx_core::capture::{CaptureRecord, DeadLetterReason, ProduceError, Topic};
use tpx_testkit::InMemoryProducer;

use crate::capture::{ACK, CAPTURE, STATUS};
use crate::claim::ClaimStore;
use crate::config::Config;
use crate::mirror::{CLUSTER, LOGICAL, MirrorBody, PHYSICAL, REQUEST_ID, ROUTE, TENANT};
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
    let c = config(dir.path());
    rig_config(dir, kafka, &c)
}

fn rig_config(dir: tempfile::TempDir, kafka: InMemoryProducer, config: &Config) -> Rig {
    let clock = Arc::new(FakeClock::new());
    let claims = ClaimStore::with_store(Arc::new(InMemory::new()), "s3://caps/".into(), "");
    let bridge = Bridge::start(
        config,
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

type Frames = StreamBody<
    futures_util::stream::Iter<std::vec::IntoIter<Result<Frame<Bytes>, std::convert::Infallible>>>,
>;

/// A capture stream for `body`, its trailers carrying `status` if any.
fn stream(id: &str, ns: &str, body: &'static [u8], status: Option<u32>) -> Request<Frames> {
    let mut frames = vec![Ok(Frame::data(Bytes::from_static(body)))];
    if let Some(status) = status {
        let t = [(
            hyper::header::HeaderName::from_static(STATUS),
            status.to_string().parse().unwrap(),
        )];
        frames.push(Ok(Frame::trailers(t.into_iter().collect())));
    }
    Request::post(format!("/v2/namespaces/t_acme__{ns}"))
        .header(REQUEST_ID, id)
        .header(TENANT, "acme")
        .header(LOGICAL, ns)
        .header(PHYSICAL, format!("t_acme__{ns}"))
        .header(CLUSTER, "b")
        .header(ROUTE, "write")
        .header(CAPTURE, "1")
        .header("content-type", "application/json")
        .header("authorization", "Bearer tpuf-upstream-key-7f3a")
        .body(StreamBody::new(futures_util::stream::iter(frames)))
        .unwrap()
}

impl Rig {
    /// A capture stream with its outcome; its answer, read in the
    /// background.
    async fn write(&self, id: &str, ns: &str, body: &'static [u8], status: u32) {
        let r = self.open(stream(id, ns, body, Some(status))).await;
        tokio::spawn(r.collect());
    }

    /// The answer to `req`, which must be taken.
    async fn open<B>(&self, req: Request<B>) -> MirrorBody
    where
        B: Body<Data = Bytes> + Unpin + Send + 'static,
        B::Error: Send,
    {
        let r = self.bridge.mirrors.handle(req).await;
        assert_eq!(r.status(), 200);
        r.into_body()
    }

    /// A capture stream whose body is sent now and whose outcome is
    /// sent later, with [`finish`]; its answer is read in the background.
    async fn later(&self, id: &str, ns: &str, body: &'static [u8]) -> Later {
        let (tx, rx) = tokio::sync::mpsc::channel(4);
        tx.send(Ok(Frame::data(Bytes::from_static(body))))
            .await
            .unwrap();
        let frames = StreamBody::new(tokio_stream::wrappers::ReceiverStream::new(rx));
        let (parts, _) = stream(id, ns, b"", None).into_parts();
        let r = self.open(Request::from_parts(parts, frames)).await;
        tokio::spawn(r.collect());
        tx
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

/// The rest of a stream opened by [`Rig::later`].
type Later = tokio::sync::mpsc::Sender<Result<Frame<Bytes>, std::io::Error>>;

/// Send `status` as `stream`'s outcome and end it.
async fn finish(stream: Later, status: u16) {
    let t = [(
        hyper::header::HeaderName::from_static(STATUS),
        status.to_string().parse().unwrap(),
    )];
    stream
        .send(Ok(Frame::trailers(t.into_iter().collect())))
        .await
        .unwrap();
}

/// Break `stream` off, as a reset does.
async fn break_off(stream: Later) {
    stream
        .send(Err(std::io::Error::other("reset")))
        .await
        .unwrap();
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
    drop(
        r.bridge
            .mirrors
            .handle(stream("gone", "orders", b"{}", None)),
    );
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
async fn writes_to_one_namespace_publish_as_they_complete() {
    let r = rig();
    // Streams first, outcomes in reverse: each leaves when it completes.
    let mut open = Vec::new();
    for id in ["a", "b", "c", "d"] {
        open.push(r.later(id, "orders", b"{}").await);
    }
    while let Some(s) = open.pop() {
        finish(s, 200).await;
    }
    r.until("four", |r| r.ids(Topic::Mutations).len() == 4)
        .await;
    assert_eq!(r.ids(Topic::Mutations), ["d", "c", "b", "a"]);
}

#[tokio::test(start_paused = true)]
async fn a_mirror_without_outcome_is_dead_lettered_after_the_timeout() {
    let r = rig();
    tokio::spawn(r.open(stream("a", "orders", b"{}", None)).await.collect());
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
    // Over the inline cap, the body streams to the store as it arrives,
    // before the stream's outcome is known; a failed write's is deleted.
    r.write("f", "orders", body, 500).await;
    r.until("the drop", |r| {
        r.metric("tpx_bridge_dropped_total", &[("reason", "status")]) == 1
    })
    .await;
    for _ in 0..1_000 {
        if r.claims.get(&url).await.is_err() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the failed write's body is still stored");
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

// In real time: see pipeline_load_tests.rs.
#[tokio::test]
async fn a_capture_stream_is_acked_once_its_record_is_spooled() {
    let r = rig();
    let answer = r.open(stream("c", "orders", b"{}", Some(200))).await;
    let trailers = answer.collect().await.unwrap().trailers().cloned();
    assert_eq!(trailers.unwrap()[ACK], "spooled");
    assert_eq!(r.bridge.shared.acks.waiting(), 0);
    r.until("the record", |r| r.ids(Topic::Mutations) == ["c"])
        .await;
}

#[path = "pipeline_load_tests.rs"]
mod load;
