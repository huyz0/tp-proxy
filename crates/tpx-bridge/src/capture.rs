//! Capture streams (ADR 0031): the filter sends a captured write here
//! itself and holds its client until the record is spooled.
//!
//! A capture stream is a mirror with `x-tpx-capture: 1`. It is answered
//! as soon as the join has a place for it, before its body is read, so
//! the filter can forward the write knowing the bridge has it. While the
//! body is read, the answer's body reports the bytes read so far, which
//! the filter uses as a window. The upstream's status arrives as the
//! request's trailer `x-tpx-status`, in place of the access log. For a
//! 2xx, the answer ends with the trailer `x-tpx-ack`: `spooled` once the
//! record is in the spool, `failed` when it never will be.

use bytes::Bytes;
use http_body_util::{BodyExt as _, StreamBody};
use hyper::body::{Body, Frame};
use hyper::{HeaderMap, Response, StatusCode};
use tokio::sync::{mpsc, oneshot};
use tokio_stream::StreamExt as _;
use tokio_stream::wrappers::ReceiverStream;

use crate::acks::Ack;
use crate::join::{MirrorId, Outcome};
use crate::mirror::{MirrorBody, Mirrors, Pending, StoreAt, reply};
use crate::pipeline::Event;

/// Marks a capture stream.
pub const CAPTURE: &str = "x-tpx-capture";
/// The request trailer carrying the upstream's status.
pub const STATUS: &str = "x-tpx-status";
/// The answer's trailer: `spooled` or `failed`.
pub const ACK: &str = "x-tpx-ack";
/// Body bytes between read reports, at most.
pub const REPORT_EVERY: usize = 64 << 10;

/// Whether `h` marks a capture stream.
#[must_use]
pub fn is_capture(h: &HeaderMap) -> bool {
    h.get(CAPTURE).is_some_and(|v| v.as_bytes() == b"1")
}

/// A read report: the body bytes read so far, 8 bytes little-endian.
#[must_use]
pub fn report(read: usize) -> Frame<Bytes> {
    Frame::data(Bytes::copy_from_slice(&(read as u64).to_le_bytes()))
}

fn status(trailers: Option<&HeaderMap>) -> Option<u16> {
    trailers?.get(STATUS)?.to_str().ok()?.parse().ok()
}

fn ack(a: Ack) -> Frame<Bytes> {
    let mut t = HeaderMap::new();
    t.insert(ACK, hyper::header::HeaderValue::from_static(a.as_str()));
    Frame::trailers(t)
}

impl Mirrors {
    /// Answer a capture stream: 503 when the join has no place for it,
    /// else 200 at once and the body read behind it.
    pub(crate) async fn capture<B>(
        self,
        mut answer: Answer,
        at: StoreAt,
        body: B,
    ) -> Response<MirrorBody>
    where
        B: Body<Data = Bytes> + Unpin + Send + 'static,
        B::Error: Send,
    {
        let Some(id) = answer.recv().await else {
            return reply(StatusCode::SERVICE_UNAVAILABLE);
        };
        self.metrics.inc("tpx_bridge_capture_streams_total", &[]);
        let (tx, frames) = mpsc::channel(16);
        tokio::spawn(async move { self.capture_body(id, at, body, tx).await });
        let frames = ReceiverStream::new(frames).map(Ok::<_, std::convert::Infallible>);
        Response::new(StreamBody::new(frames).boxed())
    }

    async fn capture_body<B>(
        &self,
        id: MirrorId,
        at: StoreAt,
        mut body: B,
        tx: mpsc::Sender<Frame<Bytes>>,
    ) where
        B: Body<Data = Bytes> + Unpin,
    {
        let mut pending = Pending {
            id: Some(id),
            events: self.events.clone(),
        };
        // A body that broke off: the guard tells the join, and the stream
        // ends without an answer.
        let Some(read) = self.read_body(&at, &mut body, &tx).await else {
            return;
        };
        let failed = read.body.is_err();
        let Some(status) = status(read.trailers.as_ref()) else {
            // No outcome: the join dead-letters it once its timeout passes.
            self.deliver(&mut pending, read.body).await;
            return;
        };
        let succeeded = (200..300).contains(&status);
        if succeeded && failed {
            self.send_ack(&tx, Ack::Failed).await;
        }
        let wait = (succeeded && !failed).then(|| self.acks.wait(id));
        let outcome = Outcome { id, status };
        let class = if succeeded { "2xx" } else { "other" };
        self.metrics.inc(
            "tpx_bridge_outcomes_total",
            &[("route", at.route.as_str()), ("class", class)],
        );
        // The outcome goes first, so a body the join then refuses (over
        // `max_pending_bytes`) or that never came whole (over
        // `max_body_bytes`, a failed claim check) finds a 2xx there and is
        // counted as a gap.
        if self.events.send(Event::Outcome(outcome)).await.is_err() {
            self.acks.forget(id);
            return;
        }
        self.deliver(&mut pending, read.body).await;
        let Some(wait) = wait else { return };
        let answer = if let Ok(Ok(a)) = tokio::time::timeout(self.ack_timeout, wait).await {
            a
        } else {
            self.acks.forget(id);
            Ack::Failed
        };
        self.send_ack(&tx, answer).await;
    }

    async fn send_ack(&self, tx: &mpsc::Sender<Frame<Bytes>>, a: Ack) {
        self.metrics
            .inc("tpx_bridge_capture_acks_total", &[("ack", a.as_str())]);
        let _ = tx.send(ack(a)).await;
    }
}

/// The join's answer to a stream's `Started`. Dropped before it is read
/// (the stream reset while the join was slow), it tells the join the
/// stream is gone, so its entry never blocks the namespace.
pub(crate) struct Answer {
    pub(crate) rx: Option<oneshot::Receiver<Option<MirrorId>>>,
    pub(crate) events: mpsc::Sender<Event>,
}

impl Answer {
    async fn recv(&mut self) -> Option<MirrorId> {
        let id = match self.rx.as_mut() {
            Some(rx) => rx.await.ok().flatten(),
            None => None,
        };
        self.rx = None;
        id
    }
}

impl Drop for Answer {
    fn drop(&mut self) {
        let Some(mut rx) = self.rx.take() else { return };
        // Closed first: an answer not yet sent fails at the join, which
        // gives the entry up; one already sent is given up here.
        rx.close();
        if let Ok(Some(id)) = rx.try_recv() {
            drop(Pending {
                id: Some(id),
                events: self.events.clone(),
            });
        }
    }
}

#[cfg(test)]
#[path = "capture_tests.rs"]
mod tests;
