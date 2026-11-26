//! Draining on stop (P16, H3 of the review), over a loopback socket and
//! HTTP/2, as Envoy connects.

use std::convert::Infallible;

use http_body_util::{BodyExt as _, StreamBody};
use hyper::body::Frame;
use hyper::header::HeaderValue;
use object_store::memory::InMemory;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};
use tokio_stream::wrappers::{ReceiverStream, TcpListenerStream};
use tpx_core::FakeClock;
use tpx_testkit::InMemoryProducer;

use super::*;
use crate::capture::{ACK, CAPTURE, STATUS};
use crate::config::Config;

type Body = StreamBody<ReceiverStream<Result<Frame<Bytes>, Infallible>>>;

struct Rig {
    addr: std::net::SocketAddr,
    stop: Option<oneshot::Sender<()>>,
    serve: tokio::task::JoinHandle<Drained>,
    bridge: Bridge,
    _dir: tempfile::TempDir,
}

async fn rig(drain: Duration) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let config = Config {
        spool_dir: dir.path().join("spool"),
        ..Config::default()
    };
    let claims = ClaimStore::with_store(Arc::new(InMemory::new()), "s3://caps/".into(), "");
    let bridge = Bridge::start(
        &config,
        Arc::new(InMemoryProducer::new()),
        claims,
        Arc::new(FakeClock::new()),
    )
    .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let (stop, stopped) = oneshot::channel::<()>();
    let serve = tokio::spawn(serve_mirrors(
        TcpListenerStream::new(listener),
        bridge.mirrors.clone(),
        async {
            let _ = stopped.await;
        },
        drain,
    ));
    Rig {
        addr,
        stop: Some(stop),
        serve,
        bridge,
        _dir: dir,
    }
}

async fn client(addr: std::net::SocketAddr) -> hyper::client::conn::http2::SendRequest<Body> {
    let tcp = TcpStream::connect(addr).await.unwrap();
    let (send, conn) =
        hyper::client::conn::http2::handshake(TokioExecutor::new(), TokioIo::new(tcp))
            .await
            .unwrap();
    tokio::spawn(conn);
    send
}

/// A capture stream whose body and trailers go through the sender.
fn capture(
    id: &'static str,
) -> (
    mpsc::Sender<Result<Frame<Bytes>, Infallible>>,
    Request<Body>,
) {
    let (tx, rx) = mpsc::channel(4);
    let mut r = Request::post("http://bridge/v2/namespaces/t_acme__orders")
        .body(StreamBody::new(ReceiverStream::new(rx)))
        .unwrap();
    for (k, v) in [
        ("x-request-id", id),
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

async fn finish(tx: &mpsc::Sender<Result<Frame<Bytes>, Infallible>>) {
    tx.send(Ok(Frame::data(Bytes::from_static(b"{}"))))
        .await
        .unwrap();
    let mut t = hyper::HeaderMap::new();
    t.insert(STATUS, HeaderValue::from_static("200"));
    tx.send(Ok(Frame::trailers(t))).await.unwrap();
}

/// P16-AC4: on stop, the bridge refuses new connections and new streams,
/// and waits for the streams it admitted: their writes still end
/// `spooled`.
#[tokio::test]
async fn p16_ac4_a_stop_waits_for_admitted_streams_and_admits_no_more() {
    let mut r = rig(Duration::from_secs(5)).await;
    let mut send = client(r.addr).await;
    let (body, req) = capture("in-flight");
    let resp = send.send_request(req).await.unwrap();
    assert_eq!(resp.status(), 200, "admitted");
    r.stop.take().unwrap().send(()).unwrap();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        !r.serve.is_finished(),
        "the stop waits for the admitted stream"
    );
    assert!(
        TcpStream::connect(r.addr).await.is_err(),
        "no new connection is taken"
    );
    let (_late, late) = capture("late");
    let refused = match send.ready().await {
        Err(_) => true,
        Ok(()) => send.send_request(late).await.is_err(),
    };
    assert!(refused, "no new stream is admitted after the GOAWAY");
    finish(&body).await;
    let trailers = resp
        .into_body()
        .collect()
        .await
        .unwrap()
        .trailers()
        .cloned();
    assert_eq!(trailers.unwrap()[ACK], "spooled");
    assert_eq!(r.serve.await.unwrap(), Drained::Complete);
}

/// A stream that never finishes is given up when the drain timeout ends;
/// the count is of the connections still open then, not at the stop.
#[tokio::test]
async fn a_stop_gives_up_on_a_stream_that_never_finishes() {
    let mut r = rig(Duration::from_millis(1_500)).await;
    let mut send = client(r.addr).await;
    let (_body, req) = capture("stuck");
    let resp = send.send_request(req).await.unwrap();
    assert_eq!(resp.status(), 200);
    let mut other = client(r.addr).await;
    let (body, req) = capture("done");
    let done = other.send_request(req).await.unwrap();
    r.stop.take().unwrap().send(()).unwrap();
    finish(&body).await;
    let trailers = done
        .into_body()
        .collect()
        .await
        .unwrap()
        .trailers()
        .cloned();
    assert_eq!(trailers.unwrap()[ACK], "spooled");
    drop(other);
    assert_eq!(r.serve.await.unwrap(), Drained::Abandoned(1));
}

/// The spool keeps room for everything admitted: the join's bodies and
/// the records decided but not yet appended.
#[test]
fn the_spool_margin_covers_what_is_decided_but_not_yet_spooled() {
    let c = Config::default();
    let decided = (crate::pipeline::BATCH * 5 * c.inline_cap_bytes) as u64;
    assert_eq!(admitted_bytes(&c), c.max_pending_bytes as u64 + decided);
}

/// `/live` and `/ready` fail once a pipeline task has stopped, and
/// `/ready` while the spool is full (P17, H9 of the review).
#[tokio::test]
async fn p17_ac3_ready_fails_on_a_stopped_pipeline_or_a_full_spool() {
    let r = rig(Duration::from_secs(1)).await;
    let admin = r.bridge.admin();
    let status = |path| admin_reply(path, &admin).0;
    assert_eq!(
        (status("/live"), status("/ready")),
        (StatusCode::OK, StatusCode::OK)
    );
    assert!(
        admin_reply("/metrics", &admin)
            .1
            .contains("tpx_bridge_spooled_bytes")
    );
    assert_eq!(status("/nope"), StatusCode::NOT_FOUND);

    admin.room.full();
    assert_eq!(
        status("/live"),
        StatusCode::OK,
        "a full spool is not a dead bridge"
    );
    assert_eq!(
        admin_reply("/ready", &admin),
        (StatusCode::SERVICE_UNAVAILABLE, "spool full\n".into())
    );
    admin.room.set(0);
    assert_eq!(status("/ready"), StatusCode::OK);

    r.bridge.tasks[2].abort();
    tokio::time::timeout(Duration::from_secs(5), r.bridge.health.stopped())
        .await
        .unwrap();
    assert_eq!(status("/live"), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(status("/ready"), StatusCode::SERVICE_UNAVAILABLE);
}
