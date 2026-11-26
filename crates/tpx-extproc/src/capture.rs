//! Capture streams to the bridge, for the ext_proc backend (ADR 0037).
//!
//! The module opens each capture stream through Envoy's own HTTP/2 client
//! to the bridge's cluster. The service has no Envoy to ask, so it keeps
//! one HTTP/2 connection to the bridge itself (`--bridge`), opened on the
//! first capture and again after it fails, and runs each capture stream as
//! a task on it. The task turns what the bridge answers into the
//! [`CaptureEvent`]s the brain takes, and the stream's task hands them to
//! the brain as it does a wake.

use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::Arc;

use bytes::Bytes;
use http_body_util::{BodyExt as _, StreamBody};
use hyper::body::Frame;
use hyper::client::conn::http2::SendRequest;
use hyper::{HeaderMap, Request};
use hyper_util::rt::{TokioExecutor, TokioIo};
use tokio::sync::{Mutex, mpsc};
use tokio::task::AbortHandle;
use tokio_stream::wrappers::UnboundedReceiverStream;
use tpx_filter::{Ack, CaptureEvent, ReadReports};

/// A capture stream's request body: data, then the outcome trailers.
type Body = StreamBody<UnboundedReceiverStream<Result<Frame<Bytes>, Infallible>>>;

/// The outcome trailer the filter ends a capture stream with.
const STATUS_TRAILER: &str = "x-tpx-status";
/// The bridge's acknowledgement trailer.
const ACK_TRAILER: &str = "x-tpx-ack";

/// The service's HTTP/2 connection to the bridge, shared by every stream.
#[derive(Debug)]
pub struct Bridge {
    addr: Box<str>,
    conn: Mutex<Option<SendRequest<Body>>>,
}

impl Bridge {
    /// A bridge at `addr` (`host:port`), connected on first use.
    #[must_use]
    pub fn new(addr: &str) -> Arc<Self> {
        Arc::new(Self {
            addr: addr.into(),
            conn: Mutex::new(None),
        })
    }

    /// The open connection, or a new one when there is none or it closed.
    async fn sender(&self) -> Option<SendRequest<Body>> {
        let mut conn = self.conn.lock().await;
        if let Some(c) = conn.as_ref()
            && !c.is_closed()
        {
            return Some(c.clone());
        }
        let tcp = tokio::net::TcpStream::connect(&*self.addr).await.ok()?;
        // The bridge's answers are small frames the filter waits on: Nagle
        // would hold each for the peer's delayed ACK.
        tcp.set_nodelay(true).ok()?;
        let (send, driver) =
            hyper::client::conn::http2::handshake(TokioExecutor::new(), TokioIo::new(tcp))
                .await
                .ok()?;
        tokio::spawn(async move {
            let _ = driver.await;
        });
        *conn = Some(send.clone());
        Some(send)
    }
}

/// One open capture stream: where its body goes, and its task.
#[derive(Debug)]
struct Open {
    body: mpsc::UnboundedSender<Result<Frame<Bytes>, Infallible>>,
    task: AbortHandle,
}

/// A stream's capture streams, and where their events go.
#[derive(Debug)]
pub struct Captures {
    bridge: Arc<Bridge>,
    events: mpsc::UnboundedSender<(u64, CaptureEvent)>,
    open: HashMap<u64, Open>,
    next: u64,
}

impl Captures {
    /// Capture streams to `bridge`, their events sent to `events`.
    #[must_use]
    pub fn new(bridge: Arc<Bridge>, events: mpsc::UnboundedSender<(u64, CaptureEvent)>) -> Self {
        Self {
            bridge,
            events,
            open: HashMap::new(),
            next: 1,
        }
    }

    /// Open a stream with `headers`; its id. It is never refused here: a
    /// bridge that cannot be reached resets it, as Envoy would.
    pub(crate) fn start(&mut self, headers: &[(&str, &[u8])]) -> Option<u64> {
        let req = request(headers)?;
        let id = self.next;
        self.next += 1;
        let (body, rx) = mpsc::unbounded_channel();
        let req = req
            .body(StreamBody::new(UnboundedReceiverStream::new(rx)))
            .ok()?;
        let task = tokio::spawn(run(Arc::clone(&self.bridge), id, req, self.events.clone()));
        self.open.insert(
            id,
            Open {
                body,
                task: task.abort_handle(),
            },
        );
        Some(id)
    }

    /// Send `data` on `stream`.
    pub(crate) fn data(&mut self, stream: u64, data: &[u8]) {
        if let Some(o) = self.open.get(&stream) {
            let _ = o.body.send(Ok(Frame::data(Bytes::copy_from_slice(data))));
        }
    }

    /// End `stream` with the outcome trailer.
    pub(crate) fn trailers(&mut self, stream: u64, status: u16) {
        if let Some(o) = self.open.get(&stream) {
            let mut t = HeaderMap::new();
            t.insert(STATUS_TRAILER, status.into());
            let _ = o.body.send(Ok(Frame::trailers(t)));
        }
    }

    /// Abandon `stream`: its task ends, which resets it on the bridge.
    pub(crate) fn reset(&mut self, stream: u64) {
        if let Some(o) = self.open.remove(&stream) {
            o.task.abort();
        }
    }

    /// `stream` ended: forget it.
    pub(crate) fn ended(&mut self, stream: u64) {
        self.open.remove(&stream);
    }
}

impl Drop for Captures {
    fn drop(&mut self) {
        for o in self.open.values() {
            o.task.abort();
        }
    }
}

/// The request for `headers`: its pseudo-headers become the method and
/// the URI, the rest are copied.
fn request(headers: &[(&str, &[u8])]) -> Option<hyper::http::request::Builder> {
    let find = |n: &str| headers.iter().find(|(k, _)| *k == n).map(|(_, v)| *v);
    let path = std::str::from_utf8(find(":path")?).ok()?;
    let authority = std::str::from_utf8(find(":authority")?).ok()?;
    let mut req = Request::builder()
        .method(find(":method")?)
        .uri(format!("http://{authority}{path}"));
    for (n, v) in headers.iter().filter(|(n, _)| !n.starts_with(':')) {
        req = req.header(*n, *v);
    }
    Some(req)
}

/// Drive one capture stream to its end, sending what the bridge answers.
async fn run(
    bridge: Arc<Bridge>,
    id: u64,
    req: Request<Body>,
    events: mpsc::UnboundedSender<(u64, CaptureEvent)>,
) {
    let send = |e| {
        let _ = events.send((id, e));
    };
    let Some(mut conn) = bridge.sender().await else {
        return send(CaptureEvent::Reset);
    };
    let Ok(resp) = conn.send_request(req).await else {
        return send(CaptureEvent::Reset);
    };
    send(CaptureEvent::Headers(resp.status().as_u16()));
    let mut body = resp.into_body();
    let mut reports = ReadReports::default();
    while let Some(frame) = body.frame().await {
        let Ok(frame) = frame else {
            return send(CaptureEvent::Reset);
        };
        match frame.into_data() {
            Ok(data) => {
                if let Some(n) = reports.feed(&data) {
                    send(CaptureEvent::Read(n));
                }
            }
            Err(frame) => {
                let ack = frame
                    .trailers_ref()
                    .and_then(|t| t.get(ACK_TRAILER))
                    .and_then(|v| Ack::parse(v.as_bytes()));
                return send(CaptureEvent::Done { ack });
            }
        }
    }
    send(CaptureEvent::Done { ack: None });
}

#[cfg(test)]
#[path = "capture_tests.rs"]
mod tests;
