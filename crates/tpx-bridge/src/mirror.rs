//! The mirror receiver: Envoy's shadow copy of each captured request.
//!
//! Only the headers named here are read, and only into typed fields, so
//! `authorization`, any configured credential header and every other header
//! the mirror carries are dropped on receipt (ADR 0012's second guard). A
//! mirror's answer is immediate and empty, and Envoy ignores it; a capture
//! stream's is in [`crate::capture`].

use std::convert::Infallible;
use std::sync::Arc;
use std::time::Duration;

use bytes::{Bytes, BytesMut};
use http_body_util::BodyExt as _;
use hyper::body::{Body, Frame};
use hyper::{HeaderMap, Request, Response, StatusCode};
use tokio::sync::{mpsc, oneshot};
use tpx_core::{LogicalNamespace, PhysicalNamespace, Region, Route, TenantId};

use crate::acks::Acks;
use crate::claim::{ClaimStore, Upload};
use crate::join::{DropReason, MirrorHead, MirrorId, Payload};
use crate::metrics::Metrics;
use crate::pipeline::Event;

/// Envoy's request id, shared with the access log entry.
pub const REQUEST_ID: &str = "x-request-id";
/// `tpx_filter::TENANT_HEADER`.
pub const TENANT: &str = "x-tpx-tenant";
/// `tpx_filter::LOGICAL_HEADER`.
pub const LOGICAL: &str = "x-tpx-logical-ns";
/// `tpx_filter::PHYSICAL_HEADER`.
pub const PHYSICAL: &str = "x-tpx-physical-ns";
/// `tpx_filter::CLUSTER_HEADER`: the region.
pub const CLUSTER: &str = "x-tpx-cluster";
/// `tpx_filter::ROUTE_HEADER`: set on captured routes only.
pub const ROUTE: &str = "x-tpx-route";

/// Why a mirror's headers were refused. It names a header, never a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Invalid(pub &'static str);

fn text<'a>(h: &'a HeaderMap, name: &'static str) -> Result<&'a str, Invalid> {
    h.get(name)
        .and_then(|v| v.to_str().ok())
        .filter(|v| !v.is_empty())
        .ok_or(Invalid(name))
}

/// The write a mirror describes.
///
/// # Errors
///
/// A missing or invalid identity header, or a route that is not captured.
pub fn head(method: &str, h: &HeaderMap) -> Result<MirrorHead, Invalid> {
    let route = Route::parse(text(h, ROUTE)?)
        .filter(|r| r.is_captured())
        .ok_or(Invalid(ROUTE))?;
    Ok(MirrorHead {
        request_id: text(h, REQUEST_ID)?.to_owned(),
        tenant: TenantId::parse(text(h, TENANT)?).map_err(|_| Invalid(TENANT))?,
        logical: LogicalNamespace::parse(text(h, LOGICAL)?).map_err(|_| Invalid(LOGICAL))?,
        physical: PhysicalNamespace::parse(text(h, PHYSICAL)?).map_err(|_| Invalid(PHYSICAL))?,
        region: Region::parse(text(h, CLUSTER)?).map_err(|_| Invalid(CLUSTER))?,
        route,
        method: method.to_owned(),
        content_type: text(h, "content-type").ok().map(str::to_owned),
    })
}

/// What the receiver shares across connections.
#[derive(Debug, Clone)]
pub struct Mirrors {
    /// To the join.
    pub events: mpsc::Sender<Event>,
    /// A body over this is refused.
    pub max_body_bytes: usize,
    /// A body over this streams to `claims` as it arrives, rather than
    /// being held.
    pub inline_cap_bytes: usize,
    /// Where large bodies go.
    pub claims: ClaimStore,
    /// Counters.
    pub metrics: Arc<Metrics>,
    /// Capture streams waiting for their record to be spooled.
    pub acks: Acks,
    /// How long a capture stream waits for that before it answers
    /// `failed`.
    pub ack_timeout: Duration,
}

/// Tells the join a mirror broke off if the handler is dropped before the
/// body completed (the connection went away).
pub(crate) struct Pending {
    pub(crate) id: Option<MirrorId>,
    pub(crate) events: mpsc::Sender<Event>,
}

impl Pending {
    fn finish(&mut self, event: impl FnOnce(MirrorId) -> Event) -> Option<Event> {
        self.id.take().map(event)
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if let Some(id) = self.id.take() {
            let ev = Event::Aborted {
                id,
                reason: DropReason::MirrorIncomplete,
            };
            if let Err(mpsc::error::TrySendError::Full(ev)) = self.events.try_send(ev) {
                let tx = self.events.clone();
                tokio::spawn(async move { tx.send(ev).await });
            }
        }
    }
}

/// The body of the receiver's answers: empty for a mirror, read reports
/// and the acknowledgement for a capture stream.
pub type MirrorBody = http_body_util::combinators::BoxBody<Bytes, Infallible>;

pub(crate) fn reply(status: StatusCode) -> Response<MirrorBody> {
    let mut r = Response::new(http_body_util::Empty::new().boxed());
    *r.status_mut() = status;
    r
}

impl Mirrors {
    /// Handle one mirrored request.
    ///
    /// The mirror joins the queue for its namespace when this is called,
    /// not when the answer is polled: hyper calls a connection's service in
    /// the order its requests arrived, so two mirrors on one connection keep
    /// that order whatever order their tasks later run in (P09-AC4). A join
    /// too far behind to take it at once refuses it (503, `overflow`)
    /// rather than wait and lose the order.
    ///
    /// A request carrying `x-tpx-capture: 1` is a capture stream (ADR
    /// 0031): see [`crate::capture`].
    pub fn handle<B>(&self, req: Request<B>) -> impl Future<Output = Response<MirrorBody>> + use<B>
    where
        B: Body<Data = Bytes> + Unpin + Send + 'static,
        B::Error: Send,
    {
        let capture = crate::capture::is_capture(req.headers());
        let started = self.begin(req.method().as_str(), req.headers());
        let this = self.clone();
        async move {
            match started {
                Ok((rx, at)) if capture => this.capture(rx, at, req.into_body()).await,
                Ok((rx, at)) => this.read(rx, at, req.into_body()).await,
                Err(status) => reply(status),
            }
        }
    }

    fn begin(
        &self,
        method: &str,
        headers: &HeaderMap,
    ) -> Result<(oneshot::Receiver<Option<MirrorId>>, StoreAt), StatusCode> {
        let Ok(head) = head(method, headers) else {
            self.metrics
                .inc("tpx_bridge_dropped_total", &[("reason", "invalid_mirror")]);
            return Err(StatusCode::BAD_REQUEST);
        };
        let (tx, rx) = oneshot::channel();
        let at = StoreAt {
            physical: head.physical.clone(),
            tag: head.request_id.clone(),
            route: head.route,
        };
        match self.events.try_send(Event::Started { head, reply: tx }) {
            Ok(()) => Ok((rx, at)),
            Err(mpsc::error::TrySendError::Full(_)) => {
                self.metrics
                    .inc("tpx_bridge_dropped_total", &[("reason", "overflow")]);
                Err(StatusCode::SERVICE_UNAVAILABLE)
            }
            Err(mpsc::error::TrySendError::Closed(_)) => Err(StatusCode::SERVICE_UNAVAILABLE),
        }
    }

    async fn read<B>(
        &self,
        rx: oneshot::Receiver<Option<MirrorId>>,
        at: StoreAt,
        mut body: B,
    ) -> Response<MirrorBody>
    where
        B: Body<Data = Bytes> + Unpin,
    {
        let Ok(id) = rx.await else {
            return reply(StatusCode::SERVICE_UNAVAILABLE);
        };
        let mut pending = Pending {
            id,
            events: self.events.clone(),
        };
        let Some(read) = self.read_body(&pending, &at, &mut body, None).await else {
            return reply(StatusCode::BAD_REQUEST);
        };
        let too_large = read.too_large;
        self.deliver(&mut pending, read.body).await;
        reply(if too_large {
            StatusCode::PAYLOAD_TOO_LARGE
        } else {
            StatusCode::OK
        })
    }

    /// Read a body to its end: held, or streamed to the store over the
    /// inline cap. With `progress`, report the bytes read so far at least
    /// every [`crate::capture::REPORT_EVERY`] bytes and once at the end.
    /// `None` when the body broke off; what was streamed is given up.
    pub(crate) async fn read_body<B>(
        &self,
        pending: &Pending,
        at: &StoreAt,
        body: &mut B,
        progress: Option<&mpsc::Sender<Frame<Bytes>>>,
    ) -> Option<BodyRead>
    where
        B: Body<Data = Bytes> + Unpin,
    {
        let mut sink = Sink::Held(BytesMut::new());
        let (mut seen, mut reported, mut too_large) = (0usize, 0usize, false);
        let mut trailers = None;
        while let Some(frame) = body.frame().await {
            let Ok(frame) = frame else {
                sink.abort().await;
                return None;
            };
            match frame.into_data() {
                Ok(data) => {
                    if !too_large && seen + data.len() > self.max_body_bytes {
                        too_large = true;
                        // A capture stream reads on to its outcome and
                        // keeps reporting, so the filter is not stalled.
                        if progress.is_none() {
                            break;
                        }
                    }
                    seen += data.len();
                    // Overflowed in the join: keep reading, hold nothing.
                    if pending.id.is_some() && !too_large {
                        sink = self.take(sink, data, at).await;
                    }
                    if let Some(p) = progress
                        && seen - reported >= crate::capture::REPORT_EVERY
                    {
                        reported = seen;
                        let _ = p.send(crate::capture::report(seen)).await;
                    }
                }
                Err(frame) => trailers = frame.into_trailers().ok(),
            }
        }
        // Once at the end, even of an empty body.
        if let Some(p) = progress
            && (seen != reported || seen == 0)
        {
            let _ = p.send(crate::capture::report(seen)).await;
        }
        let body = if too_large {
            sink.abort().await;
            Err(DropReason::BodyTooLarge)
        } else {
            sink.finish().await
        };
        Some(BodyRead {
            body,
            too_large,
            trailers,
        })
    }

    /// Tell the join how the body ended.
    pub(crate) async fn deliver(&self, pending: &mut Pending, body: Result<Payload, DropReason>) {
        // Take a slot first and the id only then, with no wait between: a
        // handler dropped while waiting for room still holds the id, and
        // its guard tells the join the mirror broke off.
        if pending.id.is_some()
            && let Ok(permit) = self.events.reserve().await
        {
            let ev = match body {
                Ok(body) => pending.finish(|id| Event::Body { id, body }),
                Err(reason) => pending.finish(|id| Event::Aborted { id, reason }),
            };
            if let Some(ev) = ev {
                permit.send(ev);
            }
        }
    }

    /// Add `data` to the body: held while the body is within the inline
    /// cap, streamed to the store from the frame that takes it over.
    async fn take(&self, sink: Sink, data: Bytes, at: &StoreAt) -> Sink {
        match sink {
            Sink::Held(mut buf) if buf.len() + data.len() <= self.inline_cap_bytes => {
                buf.extend_from_slice(&data);
                Sink::Held(buf)
            }
            Sink::Held(buf) => {
                let Ok(mut up) = self.claims.begin(&at.physical, &at.tag).await else {
                    return Sink::Failed;
                };
                for part in [buf.freeze(), data] {
                    if up.write(part).await.is_err() {
                        up.abort().await;
                        return Sink::Failed;
                    }
                }
                Sink::Streaming(Box::new(up))
            }
            Sink::Streaming(mut up) => {
                if up.write(data).await.is_err() {
                    (*up).abort().await;
                    return Sink::Failed;
                }
                Sink::Streaming(up)
            }
            Sink::Failed => Sink::Failed,
        }
    }
}

/// A body read to its end.
pub(crate) struct BodyRead {
    /// What the join gets.
    pub(crate) body: Result<Payload, DropReason>,
    /// Over `max_body_bytes`.
    pub(crate) too_large: bool,
    /// The request's trailers, if it had any.
    pub(crate) trailers: Option<HeaderMap>,
}

/// Where a streamed body goes: its namespace, and the request id that
/// names the upload while it is in progress.
pub(crate) struct StoreAt {
    pub(crate) physical: PhysicalNamespace,
    pub(crate) tag: String,
    /// The write's route, for the outcome a capture stream reports.
    pub(crate) route: Route,
}

/// A mirror's body as it arrives.
enum Sink {
    /// Within the inline cap so far.
    Held(BytesMut),
    /// Over it: streaming to the claim-check store.
    Streaming(Box<Upload>),
    /// The store failed; the rest is read and dropped.
    Failed,
}

impl Sink {
    async fn finish(self) -> Result<Payload, DropReason> {
        match self {
            Self::Held(buf) => Ok(Payload::Inline(buf.freeze())),
            Self::Streaming(up) => (*up)
                .finish()
                .await
                .map(Payload::Stored)
                .map_err(|_| DropReason::ClaimFailed),
            Self::Failed => Err(DropReason::ClaimFailed),
        }
    }

    async fn abort(self) {
        if let Self::Streaming(up) = self {
            (*up).abort().await;
        }
    }
}

#[cfg(test)]
#[path = "mirror_tests.rs"]
mod tests;
