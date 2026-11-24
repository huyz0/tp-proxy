//! The mirror receiver: Envoy's shadow copy of each captured request.
//!
//! Only the headers named here are read, and only into typed fields, so
//! `authorization`, any configured credential header and every other header
//! the mirror carries are dropped on receipt (ADR 0012's second guard). The
//! answer is always immediate and empty; Envoy ignores it.

use std::sync::Arc;

use bytes::{Bytes, BytesMut};
use http_body_util::BodyExt as _;
use hyper::body::Body;
use hyper::{HeaderMap, Request, Response, StatusCode};
use tokio::sync::{mpsc, oneshot};
use tpx_core::{LogicalNamespace, PhysicalNamespace, Region, Route, TenantId};

use crate::join::{DropReason, MirrorHead, MirrorId};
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
    /// Counters.
    pub metrics: Arc<Metrics>,
}

/// Tells the join a mirror broke off if the handler is dropped before the
/// body completed (the connection went away).
struct Pending {
    id: Option<MirrorId>,
    events: mpsc::Sender<Event>,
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

fn reply(status: StatusCode) -> Response<http_body_util::Empty<Bytes>> {
    let mut r = Response::new(http_body_util::Empty::new());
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
    pub fn handle<B>(
        &self,
        req: Request<B>,
    ) -> impl Future<Output = Response<http_body_util::Empty<Bytes>>> + use<B>
    where
        B: Body<Data = Bytes> + Unpin,
    {
        let started = self.begin(req.method().as_str(), req.headers());
        let this = self.clone();
        async move {
            match started {
                Ok(rx) => this.read(rx, req.into_body()).await,
                Err(status) => reply(status),
            }
        }
    }

    fn begin(
        &self,
        method: &str,
        headers: &HeaderMap,
    ) -> Result<oneshot::Receiver<Option<MirrorId>>, StatusCode> {
        let Ok(head) = head(method, headers) else {
            self.metrics
                .inc("tpx_bridge_dropped_total", &[("reason", "invalid_mirror")]);
            return Err(StatusCode::BAD_REQUEST);
        };
        let (tx, rx) = oneshot::channel();
        match self.events.try_send(Event::Started { head, reply: tx }) {
            Ok(()) => Ok(rx),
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
        mut body: B,
    ) -> Response<http_body_util::Empty<Bytes>>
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
        let mut buf = BytesMut::new();
        let mut too_large = false;
        while let Some(frame) = body.frame().await {
            let Ok(frame) = frame else {
                return reply(StatusCode::BAD_REQUEST);
            };
            if let Ok(data) = frame.into_data() {
                if buf.len() + data.len() > self.max_body_bytes {
                    too_large = true;
                    break;
                }
                // Overflowed in the join: keep reading, hold nothing.
                if pending.id.is_some() {
                    buf.extend_from_slice(&data);
                }
            }
        }
        // Take a slot first and the id only then, with no wait between: a
        // handler dropped while waiting for room still holds the id, and
        // its guard tells the join the mirror broke off.
        if pending.id.is_some()
            && let Ok(permit) = self.events.reserve().await
        {
            let event = if too_large {
                pending.finish(|id| Event::Aborted {
                    id,
                    reason: DropReason::BodyTooLarge,
                })
            } else {
                let body = buf.freeze();
                pending.finish(|id| Event::Body { id, body })
            };
            if let Some(ev) = event {
                permit.send(ev);
            }
        }
        reply(if too_large {
            StatusCode::PAYLOAD_TOO_LARGE
        } else {
            StatusCode::OK
        })
    }
}

#[cfg(test)]
#[path = "mirror_tests.rs"]
mod tests;
