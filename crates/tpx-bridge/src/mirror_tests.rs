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
        (crate::capture::CAPTURE, "1"),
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
            inline_cap_bytes: max,
            claims: memory_claims(),
            metrics: Arc::new(Metrics::default()),
            acks: Acks::default(),
            ack_timeout: Duration::from_secs(5),
            room: crate::room::Room::unbounded(),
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

/// The answer's status, its body read in the background as Envoy would,
/// so read reports never fill the stream.
fn drained(r: Response<MirrorBody>) -> StatusCode {
    let status = r.status();
    tokio::spawn(r.into_body().collect());
    status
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
    let task =
        tokio::spawn(async move { drained(m.handle(request(Full::new(Bytes::from("{}")))).await) });
    match joined(&mut rx, Some(MirrorId::for_test(7))).await {
        Some(Event::Body { id, body }) => {
            assert_eq!(id, MirrorId::for_test(7));
            assert_eq!(body, Payload::Inline(Bytes::from("{}")));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(task.await.unwrap(), StatusCode::OK);
}

#[tokio::test]
async fn a_body_over_the_limit_is_refused() {
    let (m, mut rx) = mirrors(3);
    let task =
        tokio::spawn(
            async move { drained(m.handle(request(Full::new(Bytes::from("12345")))).await) },
        );
    match joined(&mut rx, Some(MirrorId::for_test(1))).await {
        Some(Event::Aborted { reason, .. }) => assert_eq!(reason, DropReason::BodyTooLarge),
        other => panic!("{other:?}"),
    }
    // Answered before the body: the refusal is the join's.
    assert_eq!(task.await.unwrap(), StatusCode::OK);
}

#[tokio::test]
async fn a_broken_body_tells_the_join() {
    let (m, mut rx) = mirrors(1 << 20);
    let frames: Vec<Result<Frame<Bytes>, io::Error>> = vec![
        Ok(Frame::data(Bytes::from("{"))),
        Err(io::Error::other("reset")),
    ];
    let body = StreamBody::new(futures_util::stream::iter(frames));
    let task = tokio::spawn(async move { drained(m.handle(request(body)).await) });
    match joined(&mut rx, Some(MirrorId::for_test(2))).await {
        Some(Event::Aborted { id, reason }) => {
            assert_eq!(
                (id, reason),
                (MirrorId::for_test(2), DropReason::MirrorIncomplete)
            );
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(task.await.unwrap(), StatusCode::OK);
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

/// An ADR 0011 mirror has no outcome coming: it is refused, not joined.
#[tokio::test]
async fn a_request_that_is_not_a_capture_stream_is_400_and_counted() {
    let (m, mut rx) = mirrors(1 << 20);
    let metrics = Arc::clone(&m.metrics);
    let mut r = request(Full::new(Bytes::from("{}")));
    r.headers_mut().remove(crate::capture::CAPTURE);
    assert_eq!(m.handle(r).await.status(), StatusCode::BAD_REQUEST);
    drop(m);
    assert!(rx.recv().await.is_none());
    assert_eq!(
        metrics.get(
            "tpx_bridge_dropped_total",
            &[("reason", "not_a_capture_stream")]
        ),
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
        tokio::spawn(
            async move { drained(m.handle(request(Full::<Bytes>::new(Bytes::new()))).await) },
        );
    if let Some(Event::Started { reply, .. }) = rx.recv().await {
        drop(reply);
    }
    assert_eq!(task.await.unwrap(), StatusCode::SERVICE_UNAVAILABLE);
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
        assert_eq!(p.await.unwrap().status(), StatusCode::SERVICE_UNAVAILABLE);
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

fn memory_claims() -> ClaimStore {
    ClaimStore::with_store(
        Arc::new(object_store::memory::InMemory::new()),
        "mem://c/".into(),
        "",
    )
}

/// A receiver whose bodies over `cap` stream to `claims`.
fn streaming(cap: usize, claims: ClaimStore) -> (Mirrors, mpsc::Receiver<Event>) {
    let (mut m, rx) = mirrors(1 << 30);
    m.inline_cap_bytes = cap;
    m.claims = claims;
    (m, rx)
}

/// A body in `n` frames of `size` bytes each, the `i`th all byte `b'a' + i % 26`.
fn frames(
    n: usize,
    size: usize,
) -> (
    Vec<u8>,
    impl Body<Data = Bytes, Error = io::Error> + Unpin + Send + 'static,
) {
    let parts: Vec<Bytes> = (0..n)
        .map(|i| Bytes::from(vec![b'a' + u8::try_from(i % 26).unwrap(); size]))
        .collect();
    let whole = parts.concat();
    let stream = futures_util::stream::iter(
        parts
            .into_iter()
            .map(|p| Ok::<_, io::Error>(Frame::data(p))),
    );
    (whole, StreamBody::new(stream))
}

#[tokio::test]
async fn a_body_over_the_inline_cap_streams_to_the_store_under_its_content_name() {
    let claims = memory_claims();
    let (m, mut rx) = streaming(1 << 10, claims.clone());
    // Several parts, so the upload runs while frames still arrive.
    let (whole, body) = frames(24, 1 << 20);
    let task = tokio::spawn(async move { drained(m.handle(request(body)).await) });
    let Some(Event::Body { body, .. }) = joined(&mut rx, Some(MirrorId::for_test(3))).await else {
        panic!("expected a body");
    };
    let Payload::Stored(claim) = body else {
        panic!("a 24 MiB body was held: {body:?}");
    };
    let sha: [u8; 32] = <sha2::Sha256 as sha2::Digest>::digest(&whole).into();
    assert_eq!(claim.sha256, sha);
    assert_eq!(
        claim.url,
        format!("mem://c/t_acme__orders/{}", crate::claim::hex(&sha))
    );
    assert_eq!(claims.get(&claim.url).await.unwrap(), whole);
    assert_eq!(task.await.unwrap(), StatusCode::OK);
}

#[tokio::test]
async fn a_body_at_the_inline_cap_is_held() {
    let (m, mut rx) = streaming(8, memory_claims());
    let (whole, body) = frames(2, 4);
    tokio::spawn(async move { drained(m.handle(request(body)).await) });
    match joined(&mut rx, Some(MirrorId::for_test(4))).await {
        Some(Event::Body { body, .. }) => assert_eq!(body, Payload::Inline(whole.into())),
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_streamed_body_over_the_limit_is_refused_and_its_upload_given_up() {
    let store = Arc::new(object_store::memory::InMemory::new());
    let claims = ClaimStore::with_store(store.clone(), "mem://c/".into(), "");
    let (mut m, mut rx) = streaming(4, claims);
    m.max_body_bytes = 64;
    let (_, body) = frames(10, 16);
    let task = tokio::spawn(async move { drained(m.handle(request(body)).await) });
    match joined(&mut rx, Some(MirrorId::for_test(5))).await {
        Some(Event::Aborted { reason, .. }) => assert_eq!(reason, DropReason::BodyTooLarge),
        other => panic!("{other:?}"),
    }
    assert_eq!(task.await.unwrap(), StatusCode::OK);
    let listed: Vec<_> =
        futures_util::StreamExt::collect(object_store::ObjectStore::list(&*store, None)).await;
    assert!(listed.is_empty(), "{listed:?}");
}

#[tokio::test]
async fn a_store_that_fails_mid_body_drops_the_mirror_as_claim_failed() {
    let dir = tempfile::tempdir().unwrap();
    // The namespace's directory cannot be created: a file has its name.
    std::fs::write(dir.path().join("t_acme__orders"), b"").unwrap();
    let claims = ClaimStore::new(&crate::claim::ClaimConfig::Local {
        dir: dir.path().to_owned(),
    })
    .unwrap();
    let (m, mut rx) = streaming(4, claims);
    let (_, body) = frames(4, 16);
    let task = tokio::spawn(async move { drained(m.handle(request(body)).await) });
    match joined(&mut rx, Some(MirrorId::for_test(6))).await {
        Some(Event::Aborted { reason, .. }) => assert_eq!(reason, DropReason::ClaimFailed),
        other => panic!("{other:?}"),
    }
    assert_eq!(task.await.unwrap(), StatusCode::OK);
}
