//! What the filter can ask of Envoy, and what it reports back.
//!
//! The brain never names the SDK. `tpx-module-sdk` implements
//! [`EnvoyActions`] over the Envoy v1.37.0 Rust SDK, and [`crate::fake`]
//! implements it in memory for tier 1 tests.

use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use tpx_core::{ErrorCode, Route};
use tpx_route::LocalReply;

use crate::{RequestHeaders, Strip};

/// What a header phase tells Envoy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeadersStatus {
    /// Go on to the next filter.
    Continue,
    /// Hold the headers: a resolve is in flight, a local reply was sent, or
    /// a response is being buffered for mapping.
    Stop,
}

/// What a body phase tells Envoy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyStatus {
    /// Pass the chunk on.
    Continue,
    /// Hold the chunk and keep buffering (a response being mapped).
    Buffer,
    /// Hold the chunk under flow control (request body while resolving,
    /// ADR 0016: `Continue` here would release the stopped headers).
    Watermark,
    /// Hold nothing: a local reply was sent from the body phase.
    Stop,
}

/// One of the two request body buffers the SDK exposes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BodyPart {
    /// The bytes of the current body event.
    Received,
    /// What earlier `Buffer` or `Watermark` returns held.
    Buffered,
}

/// Wakes the paused stream on its own worker (the SDK scheduler). Sent to
/// the runtime with the resolve; calling it for a stream already gone is
/// harmless.
pub trait Resume: Send {
    /// Schedule the filter's `on_scheduled` on the stream's worker.
    fn resume(self: Box<Self>);
}

/// A future the brain hands off: a resolve or a background refresh.
pub type Task = Pin<Box<dyn Future<Output = ()> + Send + 'static>>;

/// Runs tasks off the worker (the module's Tokio runtime).
pub trait Spawn: Send + Sync {
    /// Start `task`. It must never run on the calling worker thread.
    fn spawn(&self, task: Task);
    /// Fire `resume` once `delay` has passed: a capture's retry and its
    /// admission deadline (ADR 0031). The filter checks its own clock when
    /// woken, so an early or late wake is harmless.
    fn wake_after(&self, delay: Duration, resume: Box<dyn Resume>);
}

/// How the request was answered from the cache.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CacheResult {
    /// A fresh grant.
    Hit,
    /// A stale grant, served while it refreshes.
    Stale,
    /// Resolved on this request (or joined another's resolve).
    Miss,
    /// A cached refusal.
    Negative,
}

impl CacheResult {
    /// The label value: `hit`, `stale`, `miss`, `negative`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hit => "hit",
            Self::Stale => "stale",
            Self::Miss => "miss",
            Self::Negative => "negative",
        }
    }
}

/// How one request ended, as counted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Outcome {
    /// Forwarded upstream.
    Routed(CacheResult),
    /// Answered locally with this code.
    Replied(ErrorCode),
}

impl Outcome {
    /// The label value: the cache result, or the error code.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Routed(c) => c.as_str(),
            Self::Replied(e) => e.as_str(),
        }
    }
}

/// One metric event. Labels are bounded (route, outcome, code): never a
/// tenant or a namespace (docs/standards/observability.md).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Metric {
    /// One per request, when its decision is made. `route` is `None` for a
    /// request that matched no route.
    Request {
        /// The route.
        route: Option<Route>,
        /// What happened.
        outcome: Outcome,
    },
    /// One per miss this request waited on, from pause to resume.
    ResolverLatency(Duration),
    /// A local reply sent from the body or trailer phase, after the request
    /// was already counted as routed: a violation found in the body.
    BodyRefused(ErrorCode),
    /// A captured request's dealings with the bridge (ADR 0031).
    Capture(CaptureMetric),
    /// How a resolve this request waited on ended (M13 of the review):
    /// `ok`, or [`tpx_core::ResolveError::outcome`].
    ResolverOutcome(&'static str),
    /// A grant this proxy could not serve, by reason (M13): `no_credential`
    /// (a `secret_ref` the config does not hold, or an empty key) or
    /// `unroutable` (no physical namespace for the route).
    GrantError(&'static str),
}

/// The [`Metric::ResolverOutcome`] label of a resolve's answer; a resolve
/// whose sender went away without answering is `cancelled`.
pub(crate) fn resolve_outcome<T, E>(
    got: &Result<Result<T, tpx_core::ResolveError>, E>,
) -> &'static str {
    match got {
        Ok(Ok(_)) => "ok",
        Ok(Err(e)) => e.outcome(),
        Err(_) => "cancelled",
    }
}

/// What [`Metric::Capture`] counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CaptureMetric {
    /// Admitted at once.
    Admitted,
    /// Waited for room in the worker's budget.
    Queued,
    /// A capture stream refused or reset before admission, retried.
    Retried,
    /// Answered 503 `capture_unavailable`: the bridge never took it.
    Unavailable,
    /// The upstream answered 2xx and the bridge never acknowledged the
    /// record: the one loss left.
    Lost,
}

impl CaptureMetric {
    /// The label value.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Admitted => "admitted",
            Self::Queued => "queued",
            Self::Retried => "retried",
            Self::Unavailable => "capture_unavailable",
            Self::Lost => "capture_lost",
        }
    }
}

/// The bridge's acknowledgement, the `x-tpx-ack` trailer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ack {
    /// The record is in the spool.
    Spooled,
    /// It never will be.
    Failed,
}

impl Ack {
    /// The trailer value, `spooled` or `failed`; anything else is `None`.
    #[must_use]
    pub fn parse(v: &[u8]) -> Option<Self> {
        match v {
            b"spooled" => Some(Self::Spooled),
            b"failed" => Some(Self::Failed),
            _ => None,
        }
    }
}

/// What the bridge said on a capture stream, delivered by the module.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureEvent {
    /// Response headers, with their status.
    Headers(u16),
    /// The bridge has read this many body bytes in all.
    Read(u64),
    /// The response ended; `ack` is its `x-tpx-ack` trailer, if any.
    Done {
        /// The acknowledgement.
        ack: Option<Ack>,
    },
    /// The stream was reset, failed or timed out.
    Reset,
}

/// Reads the bridge's read reports out of a capture stream's response
/// body: 8-byte little-endian totals, which Envoy may split anywhere.
#[derive(Debug, Default)]
pub struct ReadReports {
    partial: [u8; 8],
    len: usize,
}

impl ReadReports {
    /// Take one response data chunk; the latest whole total in it, if any.
    pub fn feed(&mut self, mut data: &[u8]) -> Option<u64> {
        let mut last = None;
        while !data.is_empty() {
            let n = (8 - self.len).min(data.len());
            self.partial[self.len..self.len + n].copy_from_slice(&data[..n]);
            self.len += n;
            data = &data[n..];
            if self.len == 8 {
                last = Some(u64::from_le_bytes(self.partial));
                self.len = 0;
            }
        }
        last
    }
}

/// A capture stream as the filter drives it (ADR 0031). Implemented by
/// the module over the SDK's `start_http_stream`, and by
/// [`crate::fake::FakeActions`].
pub trait CaptureStream {
    /// Open a stream on `cluster`, not ended: the trailers end it. `None`
    /// when Envoy could not create it.
    fn capture_start(&mut self, cluster: &str, headers: &[(&str, &[u8])]) -> Option<u64>;
    /// Send the request body `part` on `stream`, less what `strip` drops
    /// (the inserted encryption member, ADR 0032), and return how many
    /// bytes were sent.
    fn capture_body(&mut self, stream: u64, part: BodyPart, strip: &mut Strip) -> u64;
    /// Send the outcome trailer `x-tpx-status`, which ends the request.
    fn capture_trailers(&mut self, stream: u64, status: u16);
    /// Abandon `stream`.
    fn capture_reset(&mut self, stream: u64);
}

/// The label for a route, `unknown` for none.
#[must_use]
pub const fn route_label(route: Option<Route>) -> &'static str {
    match route {
        Some(r) => r.as_str(),
        None => "unknown",
    }
}

/// What the filter can ask of Envoy for one stream.
pub trait EnvoyActions: CaptureStream {
    /// Every request header, copied once.
    fn request_headers(&self) -> RequestHeaders;
    /// Set (replace) a request header.
    fn set_request_header(&mut self, name: &str, value: &[u8]);
    /// Remove every value of a request header.
    fn remove_request_header(&mut self, name: &str);
    /// Set a filter state value. Upstream filters read it; the access log
    /// ships it only if listed (ADR 0018).
    fn set_filter_state(&mut self, key: &str, value: &[u8]);
    /// Re-match the route on the headers as they are now.
    fn clear_route_cache(&mut self);
    /// Answer the request locally; nothing goes upstream.
    fn send_local_reply(&mut self, reply: LocalReply);
    /// Release headers held by [`HeadersStatus::Stop`] after a resume.
    fn continue_decoding(&mut self);
    /// Release response headers held by [`HeadersStatus::Stop`], with the
    /// body held behind them.
    fn continue_encoding(&mut self);
    /// A handle that wakes this stream from another thread.
    fn resumer(&mut self) -> Box<dyn Resume>;
    /// The upstream response status, once response headers arrived.
    fn response_status(&self) -> Option<u16>;
    /// The first value of a response header.
    fn response_header(&self, name: &str) -> Option<Vec<u8>>;
    /// Set (replace) a response header.
    fn set_response_header(&mut self, name: &str, value: &[u8]);
    /// Remove a response header.
    fn remove_response_header(&mut self, name: &str);
    /// Take the whole response body buffered so far, leaving it empty.
    fn take_response_body(&mut self) -> Vec<u8>;
    /// Append to the response body (after [`EnvoyActions::take_response_body`]).
    fn append_response_body(&mut self, body: &[u8]);
    /// Record a metric event.
    fn metric(&mut self, metric: Metric);
    /// Call `f` once with every slice of the request body `part`, in order.
    fn with_request_body(&mut self, part: BodyPart, f: &mut dyn FnMut(&[&[u8]]));
    /// Replace the whole request body `part` with `body`.
    fn replace_request_body(&mut self, part: BodyPart, body: &[u8]);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_are_bounded_and_stable() {
        assert_eq!(route_label(None), "unknown");
        assert_eq!(route_label(Some(Route::Query)), "query");
        let all = [
            CacheResult::Hit,
            CacheResult::Stale,
            CacheResult::Miss,
            CacheResult::Negative,
        ];
        let labels: Vec<_> = all.iter().map(|c| Outcome::Routed(*c).as_str()).collect();
        assert_eq!(labels, ["hit", "stale", "miss", "negative"]);
        assert_eq!(
            Outcome::Replied(ErrorCode::TenantRefused).as_str(),
            "tenant_refused"
        );
        let capture = [
            CaptureMetric::Admitted,
            CaptureMetric::Queued,
            CaptureMetric::Retried,
            CaptureMetric::Unavailable,
            CaptureMetric::Lost,
        ];
        let labels: Vec<_> = capture.iter().map(|c| c.as_str()).collect();
        assert_eq!(
            labels,
            [
                "admitted",
                "queued",
                "retried",
                "capture_unavailable",
                "capture_lost"
            ]
        );
        assert_eq!(Ack::parse(b"spooled"), Some(Ack::Spooled));
        assert_eq!(Ack::parse(b"failed"), Some(Ack::Failed));
        assert_eq!(Ack::parse(b"Spooled"), None);
    }

    #[test]
    fn read_reports_survive_any_split() {
        let mut wire = Vec::new();
        for n in [5u64, 70_000, 1 << 40] {
            wire.extend_from_slice(&n.to_le_bytes());
        }
        for cut in 0..wire.len() {
            let mut r = ReadReports::default();
            let (a, b) = wire.split_at(cut);
            let first = r.feed(a);
            assert_eq!(r.feed(b), Some(1 << 40), "cut at {cut}");
            let want = match cut / 8 {
                0 => None,
                1 => Some(5),
                _ => Some(70_000),
            };
            assert_eq!(first, want, "cut at {cut}");
        }
        assert_eq!(ReadReports::default().feed(&[]), None);
    }
}
