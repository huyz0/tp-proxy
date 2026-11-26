use std::time::Duration;

use http_body_util::Full;
use hyper::body::Incoming;
use hyper::{Response, StatusCode};
use tokio::net::TcpListener;
use tokio::sync::oneshot;

use super::*;

/// What the fake bridge saw on one capture stream.
#[derive(Debug, Default)]
struct Seen {
    path: String,
    authority: String,
    capture: Option<String>,
    body: Vec<u8>,
    status: Option<String>,
}

/// A bridge that reads one capture stream whole, then answers 200 with a
/// read report of everything it read and `ack`, unless `status` is not
/// 200, when it answers that at once.
async fn fake_bridge(status: StatusCode, ack: &'static str) -> (String, oneshot::Receiver<Seen>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    let (tx, rx) = oneshot::channel();
    tokio::spawn(async move {
        let (io, _) = listener.accept().await.unwrap();
        let tx = std::sync::Mutex::new(Some(tx));
        let svc = hyper::service::service_fn(move |req: Request<Incoming>| {
            let tx = tx.lock().unwrap().take();
            async move {
                let mut seen = Seen {
                    path: req.uri().path().to_owned(),
                    authority: req
                        .uri()
                        .authority()
                        .map(ToString::to_string)
                        .unwrap_or_default(),
                    capture: req
                        .headers()
                        .get("x-tpx-capture")
                        .map(|v| v.to_str().unwrap().to_owned()),
                    ..Seen::default()
                };
                if status != StatusCode::OK {
                    let mut r = Response::new(Full::new(Bytes::new()));
                    *r.status_mut() = status;
                    return Ok::<_, Infallible>(r.map(http_body_util::Either::Left));
                }
                let collected = req.into_body().collect().await.unwrap();
                seen.status = collected
                    .trailers()
                    .and_then(|t| t.get(STATUS_TRAILER))
                    .map(|v| v.to_str().unwrap().to_owned());
                seen.body = collected.to_bytes().to_vec();
                let read = (seen.body.len() as u64).to_le_bytes();
                if let Some(tx) = tx {
                    let _ = tx.send(seen);
                }
                let mut trailers = HeaderMap::new();
                trailers.insert(ACK_TRAILER, ack.parse().unwrap());
                let frames = vec![
                    Ok::<_, Infallible>(Frame::data(Bytes::copy_from_slice(&read))),
                    Ok(Frame::trailers(trailers)),
                ];
                let body = StreamBody::new(tokio_stream::iter(frames));
                Ok(Response::new(http_body_util::Either::Right(body)))
            }
        });
        let _ = hyper::server::conn::http2::Builder::new(TokioExecutor::new())
            .serve_connection(TokioIo::new(io), svc)
            .await;
    });
    (addr, rx)
}

const HEADERS: [(&str, &[u8]); 4] = [
    (":method", b"POST"),
    (":path", b"/v2/namespaces/t_a__orders"),
    (":authority", b"tpx_bridge"),
    ("x-tpx-capture", b"1"),
];

async fn next(rx: &mut mpsc::UnboundedReceiver<(u64, CaptureEvent)>) -> (u64, CaptureEvent) {
    tokio::time::timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("an event")
        .expect("the channel is open")
}

/// P17-AC5: a capture stream on the service's own connection carries the
/// headers, the body and the outcome trailer to the bridge, and the
/// bridge's status, read report and acknowledgement come back as events.
#[tokio::test]
async fn p17_ac5_a_capture_stream_reaches_the_bridge_and_its_answers_come_back() {
    let (addr, seen) = fake_bridge(StatusCode::OK, "spooled").await;
    let (events, mut rx) = mpsc::unbounded_channel();
    let mut c = Captures::new(Bridge::new(&addr), events);
    let id = c.start(&HEADERS).unwrap();
    c.data(id, b"{\"upsert");
    c.data(id, b"_rows\":[]}");
    c.trailers(id, 200);
    assert_eq!(next(&mut rx).await, (id, CaptureEvent::Headers(200)));
    let seen = seen.await.unwrap();
    assert_eq!(seen.path, "/v2/namespaces/t_a__orders");
    assert_eq!(seen.authority, "tpx_bridge");
    assert_eq!(seen.capture.as_deref(), Some("1"));
    assert_eq!(seen.body, b"{\"upsert_rows\":[]}");
    assert_eq!(seen.status.as_deref(), Some("200"));
    assert_eq!(next(&mut rx).await, (id, CaptureEvent::Read(18)));
    let done = CaptureEvent::Done {
        ack: Some(Ack::Spooled),
    };
    assert_eq!(next(&mut rx).await, (id, done));
    c.ended(id);
    // The connection is kept for the next stream.
    let again = c.start(&HEADERS).unwrap();
    assert_ne!(again, id);
}

#[tokio::test]
async fn a_refusal_comes_back_as_its_status_and_an_unreachable_bridge_as_a_reset() {
    let (addr, _seen) = fake_bridge(StatusCode::SERVICE_UNAVAILABLE, "failed").await;
    let (events, mut rx) = mpsc::unbounded_channel();
    let mut c = Captures::new(Bridge::new(&addr), events.clone());
    let id = c.start(&HEADERS).unwrap();
    assert_eq!(next(&mut rx).await, (id, CaptureEvent::Headers(503)));
    assert_eq!(next(&mut rx).await, (id, CaptureEvent::Done { ack: None }));

    let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gone = closed.local_addr().unwrap().to_string();
    drop(closed);
    let mut c = Captures::new(Bridge::new(&gone), events);
    let id = c.start(&HEADERS).unwrap();
    assert_eq!(next(&mut rx).await, (id, CaptureEvent::Reset));
    assert!(
        c.start(&[(":path", b"/")]).is_none(),
        "no method or authority"
    );
}

#[tokio::test]
async fn a_reset_stream_sends_nothing_more() {
    let (addr, _seen) = fake_bridge(StatusCode::OK, "spooled").await;
    let (events, mut rx) = mpsc::unbounded_channel();
    let mut c = Captures::new(Bridge::new(&addr), events);
    let id = c.start(&HEADERS).unwrap();
    c.data(id, b"{}");
    c.reset(id);
    c.data(id, b"ignored");
    c.trailers(id, 200);
    let quiet = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await;
    assert!(
        quiet.is_err() || quiet.unwrap().is_none(),
        "no event after a reset"
    );
}

/// A stream that fails on a connection drops it, so the next one opens a
/// new connection; a failure on an older one leaves the newer in place.
#[tokio::test]
async fn a_failed_connection_is_dropped_and_an_older_failure_is_ignored() {
    let (addr, _seen) = fake_bridge(StatusCode::OK, "spooled").await;
    let bridge = Bridge::new(&addr);
    let (first, _) = bridge.sender().await.expect("connected");
    let (again, _) = bridge.sender().await.expect("still open");
    assert_eq!(first, again, "an open connection is shared");
    bridge.forget(first - 1).await;
    assert!(bridge.conn.lock().await.open.is_some(), "an older one");
    bridge.forget(first).await;
    assert!(bridge.conn.lock().await.open.is_none());
}
