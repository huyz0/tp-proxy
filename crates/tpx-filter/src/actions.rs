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

use crate::RequestHeaders;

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
pub trait EnvoyActions {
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
    }
}
