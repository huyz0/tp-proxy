use std::io;

use bytes::Bytes;
use http_body_util::{Full, StreamBody};
use hyper::body::Frame;
use hyper::header::HeaderValue;

use super::*;

fn headers() -> HeaderMap {
    let mut h = HeaderMap::new();
    for (k, v) in [
        (REQUEST_ID, "r1"),
        (TENANT, "acme"),
        (LOGICAL, "orders"),
        (PHYSICAL, "t_acme__orders"),
        (CLUSTER, "b"),
        (ROUTE, "write"),
        ("content-type", "application/json"),
        ("authorization", "Bearer tpuf-upstream-key-7f3a"),
        ("x-api-key", "client-token-91c2"),
    ] {
        h.insert(k, HeaderValue::from_static(v));
    }
    h
}

#[test]
fn the_header_names_are_the_filters() {
    assert_eq!(TENANT, tpx_filter::TENANT_HEADER);
    assert_eq!(LOGICAL, tpx_filter::LOGICAL_HEADER);
    assert_eq!(PHYSICAL, tpx_filter::PHYSICAL_HEADER);
    assert_eq!(CLUSTER, tpx_filter::CLUSTER_HEADER);
    assert_eq!(ROUTE, tpx_filter::ROUTE_HEADER);
}

/// ADR 0012's second guard: only the named headers are read, so the
/// credential headers a mirror might carry never reach the record.
#[test]
fn a_mirror_head_keeps_only_the_identity_headers() {
    let h = head("POST", &headers()).unwrap();
    assert_eq!(h.request_id, "r1");
    assert_eq!(h.physical.as_str(), "t_acme__orders");
    assert_eq!(h.route, Route::Write);
    assert_eq!(h.content_type.as_deref(), Some("application/json"));
    let dump = format!("{h:?}");
    assert!(!dump.contains("tpuf-upstream-key-7f3a") && !dump.contains("client-token-91c2"));
}

#[test]
fn a_mirror_without_its_identity_is_refused_by_header_name() {
    for name in [REQUEST_ID, TENANT, LOGICAL, PHYSICAL, CLUSTER, ROUTE] {
        let mut h = headers();
        h.remove(name);
        assert_eq!(head("POST", &h).unwrap_err(), Invalid(name));
    }
    for (name, bad) in [
        (ROUTE, "query"),
        (TENANT, "a b"),
        (LOGICAL, "a/b"),
        (PHYSICAL, "a b"),
        (CLUSTER, "a b"),
        (REQUEST_ID, ""),
    ] {
        let mut h = headers();
        h.insert(name, HeaderValue::from_static(bad));
        assert_eq!(head("POST", &h).unwrap_err(), Invalid(name), "{name}");
    }
    let mut h = headers();
    h.remove("content-type");
    assert_eq!(head("DELETE", &h).unwrap().content_type, None);
}

fn mirrors(max: usize) -> (Mirrors, mpsc::Receiver<Event>) {
    mirrors_with(max, 8)
}

fn mirrors_with(max: usize, room: usize) -> (Mirrors, mpsc::Receiver<Event>) {
    let (tx, rx) = mpsc::channel(room);
    (
        Mirrors {
            events: tx,
            max_body_bytes: max,
            metrics: Arc::new(Metrics::default()),
        },
        rx,
    )
}

fn request<B>(body: B) -> Request<B> {
    let mut r = Request::post("/v2/namespaces/t_acme__orders")
        .body(body)
        .unwrap();
    *r.headers_mut() = headers();
    r
}

/// Answer `Started` with `id` and return the next event.
async fn joined(rx: &mut mpsc::Receiver<Event>, id: Option<MirrorId>) -> Option<Event> {
    match rx.recv().await {
        Some(Event::Started { head, reply }) => {
            assert_eq!(head.request_id, "r1");
            reply.send(id).unwrap();
        }
        other => panic!("expected Started, got {other:?}"),
    }
    rx.recv().await
}

#[tokio::test]
async fn a_whole_body_goes_to_the_join_and_the_answer_is_200() {
    let (m, mut rx) = mirrors(1 << 20);
    let task = tokio::spawn(async move { m.handle(request(Full::new(Bytes::from("{}")))).await });
    match joined(&mut rx, Some(MirrorId::for_test(7))).await {
        Some(Event::Body { id, body }) => {
            assert_eq!(id, MirrorId::for_test(7));
            assert_eq!(body, "{}");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(task.await.unwrap().status(), StatusCode::OK);
}

#[tokio::test]
async fn a_body_over_the_limit_is_refused() {
    let (m, mut rx) = mirrors(3);
    let task =
        tokio::spawn(async move { m.handle(request(Full::new(Bytes::from("12345")))).await });
    match joined(&mut rx, Some(MirrorId::for_test(1))).await {
        Some(Event::Aborted { reason, .. }) => assert_eq!(reason, DropReason::BodyTooLarge),
        other => panic!("{other:?}"),
    }
    assert_eq!(task.await.unwrap().status(), StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn a_full_join_still_reads_the_body_and_holds_nothing() {
    let (m, mut rx) = mirrors(1 << 20);
    let task = tokio::spawn(async move { m.handle(request(Full::new(Bytes::from("{}")))).await });
    assert!(joined(&mut rx, None).await.is_none());
    assert_eq!(task.await.unwrap().status(), StatusCode::OK);
}

#[tokio::test]
async fn a_broken_body_tells_the_join() {
    let (m, mut rx) = mirrors(1 << 20);
    let frames: Vec<Result<Frame<Bytes>, io::Error>> = vec![
        Ok(Frame::data(Bytes::from("{"))),
        Err(io::Error::other("reset")),
    ];
    let body = StreamBody::new(futures_util::stream::iter(frames));
    let task = tokio::spawn(async move { m.handle(request(body)).await });
    match joined(&mut rx, Some(MirrorId::for_test(2))).await {
        Some(Event::Aborted { id, reason }) => {
            assert_eq!(
                (id, reason),
                (MirrorId::for_test(2), DropReason::MirrorIncomplete)
            );
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(task.await.unwrap().status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn an_invalid_mirror_is_400_and_counted() {
    let (m, mut rx) = mirrors(1 << 20);
    let metrics = Arc::clone(&m.metrics);
    let mut r = request(Full::new(Bytes::new()));
    r.headers_mut().remove(TENANT);
    assert_eq!(m.handle(r).await.status(), StatusCode::BAD_REQUEST);
    drop(m);
    assert!(rx.recv().await.is_none());
    assert_eq!(
        metrics.get("tpx_bridge_dropped_total", &[("reason", "invalid_mirror")]),
        1
    );
}

#[tokio::test]
async fn a_closed_join_is_503() {
    let (m, rx) = mirrors(1 << 20);
    drop(rx);
    let r = m.handle(request(Full::new(Bytes::new()))).await;
    assert_eq!(r.status(), StatusCode::SERVICE_UNAVAILABLE);
    // The join answers nothing: also 503.
    let (m, mut rx) = mirrors(1 << 20);
    let task =
        tokio::spawn(async move { m.handle(request(Full::<Bytes>::new(Bytes::new()))).await });
    if let Some(Event::Started { reply, .. }) = rx.recv().await {
        drop(reply);
    }
    assert_eq!(
        task.await.unwrap().status(),
        StatusCode::SERVICE_UNAVAILABLE
    );
}

/// P09-AC4, tier 1: a mirror takes its place when `handle` is called, so the
/// order hyper calls in survives answers polled the other way round.
#[tokio::test]
async fn mirrors_join_in_the_order_they_are_handled_not_polled() {
    let (m, mut rx) = mirrors(1 << 20);
    let mut ids = Vec::new();
    let answers: Vec<_> = ["a", "b", "c"]
        .into_iter()
        .map(|id| {
            let mut r = request(Full::new(Bytes::new()));
            r.headers_mut()
                .insert(REQUEST_ID, HeaderValue::from_static(id));
            ids.push(id);
            m.handle(r)
        })
        .collect();
    let polled: Vec<_> = answers.into_iter().rev().map(tokio::spawn).collect();
    for want in ids {
        match rx.recv().await {
            Some(Event::Started { head, reply }) => {
                assert_eq!(head.request_id, want);
                reply.send(None).unwrap();
            }
            other => panic!("{other:?}"),
        }
    }
    for p in polled {
        assert_eq!(p.await.unwrap().status(), StatusCode::OK);
    }
}

#[tokio::test]
async fn a_join_too_far_behind_refuses_a_mirror_as_overflow() {
    let (m, _rx) = mirrors_with(1 << 20, 1);
    let first = m.handle(request(Full::new(Bytes::new())));
    let r = m.handle(request(Full::new(Bytes::new()))).await;
    assert_eq!(r.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        m.metrics
            .get("tpx_bridge_dropped_total", &[("reason", "overflow")]),
        1
    );
    drop(first);
}
