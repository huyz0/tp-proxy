use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use http_body_util::{BodyExt as _, StreamBody};
use hyper::Request;
use hyper::header::HeaderValue;

use super::*;
use crate::acks::Acks;
use crate::claim::ClaimStore;
use crate::join::{DropReason, Payload};
use crate::metrics::Metrics;

fn mirrors(max: usize, ack_timeout: Duration) -> (Mirrors, mpsc::Receiver<Event>) {
    let (tx, rx) = mpsc::channel(8);
    let m = Mirrors {
        events: tx,
        max_body_bytes: max,
        inline_cap_bytes: max,
        claims: ClaimStore::with_store(
            Arc::new(object_store::memory::InMemory::new()),
            "mem://c/".into(),
            "",
        ),
        metrics: Arc::new(Metrics::default()),
        acks: Acks::default(),
        ack_timeout,
        room: crate::room::Room::unbounded(),
    };
    (m, rx)
}

/// A capture stream whose body arrives through the returned sender.
fn stream() -> (
    mpsc::Sender<Frame<Bytes>>,
    Request<impl Body<Data = Bytes, Error = Infallible> + Unpin + Send + 'static>,
) {
    let (tx, rx) = mpsc::channel(4);
    let body = StreamBody::new(ReceiverStream::new(rx).map(Ok::<_, Infallible>));
    let mut r = Request::post("/v2/namespaces/t_acme__orders")
        .body(body)
        .unwrap();
    for (k, v) in [
        ("x-request-id", "r1"),
        ("x-tpx-tenant", "acme"),
        ("x-tpx-logical-ns", "orders"),
        ("x-tpx-physical-ns", "t_acme__orders"),
        ("x-tpx-cluster", "b"),
        ("x-tpx-route", "write"),
        (CAPTURE, "1"),
    ] {
        r.headers_mut().insert(k, HeaderValue::from_static(v));
    }
    (tx, r)
}

fn trailers(status: &'static str) -> Frame<Bytes> {
    let mut t = HeaderMap::new();
    t.insert(STATUS, HeaderValue::from_static(status));
    Frame::trailers(t)
}

async fn started(rx: &mut mpsc::Receiver<Event>, id: Option<MirrorId>) {
    match rx.recv().await {
        Some(Event::Started { reply, .. }) => reply.send(id).unwrap(),
        other => panic!("expected Started, got {other:?}"),
    }
}

/// The answer's next frame: a read report as its total, or the ack.
enum Next {
    Read(u64),
    Ack(Option<String>),
    End,
}

async fn next(body: &mut MirrorBody) -> Next {
    let Some(frame) = body.frame().await else {
        return Next::End;
    };
    let frame = frame.unwrap();
    if frame.is_data() {
        let d = frame.into_data().unwrap();
        return Next::Read(u64::from_le_bytes(d[..].try_into().unwrap()));
    }
    let t = frame.into_trailers().unwrap();
    Next::Ack(t.get(ACK).map(|v| v.to_str().unwrap().to_owned()))
}

/// The filter's window can never be under a report's step, or it would
/// wait for a report this side never sends.
#[test]
fn the_filter_agrees_on_the_header_and_the_report_step() {
    assert_eq!(CAPTURE, tpx_filter::CAPTURE_HEADER);
    assert_eq!(REPORT_EVERY as u64, tpx_filter::MIN_STREAM_WINDOW);
}

#[test]
fn only_a_one_marks_a_capture_stream() {
    let mut h = HeaderMap::new();
    assert!(!is_capture(&h));
    h.insert(CAPTURE, HeaderValue::from_static("0"));
    assert!(!is_capture(&h));
    h.insert(CAPTURE, HeaderValue::from_static("1"));
    assert!(is_capture(&h));
    assert_eq!(status(None), None);
    let mut t = HeaderMap::new();
    t.insert(STATUS, HeaderValue::from_static("2x0"));
    assert_eq!(status(Some(&t)), None);
}

#[tokio::test]
async fn a_capture_stream_is_answered_before_its_body_and_acked_after_the_spool() {
    let (m, mut rx) = mirrors(1 << 20, Duration::from_secs(5));
    let (acks, metrics) = (m.acks.clone(), Arc::clone(&m.metrics));
    let (body_tx, req) = stream();
    let answer = tokio::spawn(async move { m.handle(req).await });
    started(&mut rx, Some(MirrorId::for_test(4))).await;
    // Answered while not one body byte has arrived.
    let resp = answer.await.unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let mut body = resp.into_body();

    body_tx
        .send(Frame::data(Bytes::from("{\"a\"")))
        .await
        .unwrap();
    body_tx.send(Frame::data(Bytes::from(":1}"))).await.unwrap();
    body_tx.send(trailers("200")).await.unwrap();
    drop(body_tx);
    assert!(matches!(next(&mut body).await, Next::Read(7)));
    // The outcome first, so a body the join refuses finds its 2xx.
    match rx.recv().await {
        Some(Event::Outcome(o)) => {
            assert_eq!((o.id, o.status), (MirrorId::for_test(4), 200));
        }
        other => panic!("{other:?}"),
    }
    match rx.recv().await {
        Some(Event::Body { id, body }) => {
            assert_eq!(id, MirrorId::for_test(4));
            assert_eq!(body, Payload::Inline(Bytes::from("{\"a\":1}")));
        }
        other => panic!("{other:?}"),
    }
    // Waiting, registered before the outcome went out.
    assert_eq!(acks.waiting(), 1);
    acks.settle(MirrorId::for_test(4), Ack::Spooled);
    assert!(matches!(next(&mut body).await, Next::Ack(Some(a)) if a == "spooled"));
    assert!(matches!(next(&mut body).await, Next::End));
    assert_eq!(metrics.get("tpx_bridge_capture_streams_total", &[]), 1);
    assert_eq!(
        metrics.get("tpx_bridge_capture_acks_total", &[("ack", "spooled")]),
        1
    );
}

#[tokio::test]
async fn reads_are_reported_at_least_every_64_kib_and_at_the_end() {
    let (m, mut rx) = mirrors(1 << 30, Duration::from_secs(5));
    let metrics = Arc::clone(&m.metrics);
    let (body_tx, req) = stream();
    let answer = tokio::spawn(async move { m.handle(req).await });
    started(&mut rx, Some(MirrorId::for_test(5))).await;
    let mut body = answer.await.unwrap().into_body();
    let feed = tokio::spawn(async move {
        for _ in 0..5 {
            let part = Bytes::from(vec![b'x'; 40 << 10]);
            body_tx.send(Frame::data(part)).await.unwrap();
        }
        body_tx.send(trailers("404")).await.unwrap();
    });
    let mut reads = Vec::new();
    loop {
        match next(&mut body).await {
            Next::Read(n) => reads.push(n),
            Next::Ack(a) => panic!("a 404 is not acked: {a:?}"),
            Next::End => break,
        }
    }
    feed.await.unwrap();
    let k = 40 << 10;
    assert_eq!(reads, vec![2 * k, 4 * k, 5 * k]);
    // The outcome still goes to the join, which publishes nothing for it.
    assert!(matches!(rx.recv().await, Some(Event::Outcome(o)) if o.status == 404));
    assert!(matches!(rx.recv().await, Some(Event::Body { .. })));
    assert_eq!(
        metrics.get(
            "tpx_bridge_outcomes_total",
            &[("route", "write"), ("class", "other")]
        ),
        1
    );
}

/// A stream reset while the join was slow to answer leaves no entry to
/// block its namespace: the join hears it is gone.
#[tokio::test]
async fn a_stream_dropped_before_reading_its_answer_tells_the_join() {
    let (m, mut rx) = mirrors(1 << 20, Duration::from_secs(5));
    let (_body_tx, req) = stream();
    let answer = m.handle(req);
    started(&mut rx, Some(MirrorId::for_test(9))).await;
    drop(answer);
    match rx.recv().await {
        Some(Event::Aborted { id, reason }) => {
            assert_eq!(
                (id, reason),
                (MirrorId::for_test(9), DropReason::MirrorIncomplete)
            );
        }
        other => panic!("{other:?}"),
    }
    // Dropped before the join answered: its send fails, as the join sees.
    let (_body_tx, req) = stream();
    drop(m.handle(req));
    match rx.recv().await {
        Some(Event::Started { reply, .. }) => assert!(reply.send(None).is_err()),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_full_join_is_503() {
    let (m, mut rx) = mirrors(1 << 20, Duration::from_secs(5));
    let (_body_tx, req) = stream();
    let answer = tokio::spawn(async move { m.handle(req).await });
    started(&mut rx, None).await;
    assert_eq!(
        answer.await.unwrap().status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
}

#[tokio::test]
async fn an_ack_that_never_comes_is_failed_and_forgotten() {
    let (m, mut rx) = mirrors(1 << 20, Duration::from_millis(20));
    let acks = m.acks.clone();
    let (body_tx, req) = stream();
    let answer = tokio::spawn(async move { m.handle(req).await });
    started(&mut rx, Some(MirrorId::for_test(6))).await;
    let mut body = answer.await.unwrap().into_body();
    body_tx.send(trailers("201")).await.unwrap();
    drop(body_tx);
    assert!(matches!(next(&mut body).await, Next::Read(0)));
    assert!(matches!(rx.recv().await, Some(Event::Outcome(_))));
    assert!(matches!(rx.recv().await, Some(Event::Body { .. })));
    assert!(matches!(next(&mut body).await, Next::Ack(Some(a)) if a == "failed"));
    assert_eq!(acks.waiting(), 0);
}

#[tokio::test]
async fn a_2xx_whose_body_was_refused_is_failed_at_once() {
    let (m, mut rx) = mirrors(3, Duration::from_secs(5));
    let acks = m.acks.clone();
    let (body_tx, req) = stream();
    let answer = tokio::spawn(async move { m.handle(req).await });
    started(&mut rx, Some(MirrorId::for_test(7))).await;
    let mut body = answer.await.unwrap().into_body();
    body_tx
        .send(Frame::data(Bytes::from("12345")))
        .await
        .unwrap();
    body_tx.send(trailers("200")).await.unwrap();
    drop(body_tx);
    assert!(matches!(rx.recv().await, Some(Event::Outcome(o)) if o.status == 200));
    match rx.recv().await {
        Some(Event::Aborted { reason, .. }) => assert_eq!(reason, DropReason::BodyTooLarge),
        other => panic!("{other:?}"),
    }
    let mut saw_ack = None;
    loop {
        match next(&mut body).await {
            Next::Read(_) => {}
            Next::Ack(a) => saw_ack = a,
            Next::End => break,
        }
    }
    assert_eq!(saw_ack.as_deref(), Some("failed"));
    assert_eq!(
        acks.waiting(),
        0,
        "nothing waits for a record that cannot be"
    );
}

#[tokio::test]
async fn a_stream_without_a_status_ends_without_an_ack() {
    let (m, mut rx) = mirrors(1 << 20, Duration::from_secs(5));
    let (body_tx, req) = stream();
    let answer = tokio::spawn(async move { m.handle(req).await });
    started(&mut rx, Some(MirrorId::for_test(8))).await;
    let mut body = answer.await.unwrap().into_body();
    body_tx.send(Frame::data(Bytes::from("{}"))).await.unwrap();
    drop(body_tx);
    assert!(matches!(next(&mut body).await, Next::Read(2)));
    assert!(matches!(next(&mut body).await, Next::End));
    assert!(matches!(rx.recv().await, Some(Event::Body { .. })));
}

#[tokio::test]
async fn a_closed_join_forgets_the_wait() {
    let (m, mut rx) = mirrors(1 << 20, Duration::from_secs(5));
    let acks = m.acks.clone();
    let (body_tx, req) = stream();
    let answer = tokio::spawn(async move { m.handle(req).await });
    started(&mut rx, Some(MirrorId::for_test(9))).await;
    let mut body = answer.await.unwrap().into_body();
    // The join is gone before the outcome can reach it.
    drop(rx);
    body_tx.send(trailers("200")).await.unwrap();
    drop(body_tx);
    assert!(matches!(next(&mut body).await, Next::Read(0)));
    assert!(matches!(next(&mut body).await, Next::End));
    assert_eq!(acks.waiting(), 0);
}
