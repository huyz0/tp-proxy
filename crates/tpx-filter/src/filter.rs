//! The per-request state machine: `Start -> Resolving -> Routed -> Done`.
//!
//! A hit decides on the worker and continues. A miss spawns the cache's
//! singleflight resolve, returns `Stop`, and finishes in
//! [`Filter::on_scheduled`] once the resume handle fires (ADR 0016).

use std::sync::Arc;

use tokio::sync::oneshot;
use tpx_cache::{Cache, CachedGrant, Lookup};
use tpx_core::{Clock, ErrorCode, ResolveError, ResolveRequest, Resolver, Route, Timestamp};
use tpx_json::Rules;
use tpx_route::{Classified, local_reply};

use crate::actions::{
    BodyPart, CacheResult, EnvoyActions, HeadersStatus, Metric, Outcome, Spawn, resolve_outcome,
};
use crate::body::{Body, Step};
use crate::classified::classified;
use crate::{RequestHeaders, Settings};

/// Set on the forwarded request for the access log and the mirror. Never
/// secrets (docs/standards/observability.md).
pub const TENANT_HEADER: &str = "x-tpx-tenant";
/// The logical namespace, absent for `List`.
pub const LOGICAL_HEADER: &str = "x-tpx-logical-ns";
/// The physical namespace, absent for `List`.
pub const PHYSICAL_HEADER: &str = "x-tpx-physical-ns";
/// The region, which the route table matches to pick a cluster (ADR 0017).
pub const CLUSTER_HEADER: &str = "x-tpx-cluster";
/// The route, on captured routes only (`Route::is_captured`): Envoy's
/// routes mirror a request to the capture bridge, and its access log keeps
/// the entry, when this is present (P09).
pub const ROUTE_HEADER: &str = "x-tpx-route";
/// Added to a routed response when `decision_header` is on:
/// `route=<route>; cache=<result>; region=<region>`. No tenant, no namespace.
pub const DECISION_HEADER: &str = "x-tpx-decision";
/// The filter state key holding the upstream credential. An upstream
/// `header_mutation` filter on each turbopuffer cluster turns it into
/// `authorization: Bearer <key>`; it is never a header or dynamic metadata
/// here (ADR 0018).
pub const CREDENTIAL_STATE: &str = "tpx.credential";
/// Every request header with this prefix is the proxy's own: a client's
/// copy is removed before the proxy sets its values.
pub const OWN_PREFIX: &[u8] = b"x-tpx-";

pub(crate) type Answer = Result<Arc<CachedGrant>, ResolveError>;

/// Everything the filters of one filter config share.
pub struct Brain<R> {
    pub(crate) cache: Cache,
    resolver: Arc<R>,
    spawner: Arc<dyn Spawn>,
    clock: Arc<dyn Clock>,
    pub(crate) settings: Settings,
    /// The capture budget's home (ADR 0037).
    pub(crate) budget: crate::budget::Home,
    /// What a write body may not carry and which sources it maps.
    pub(crate) write_rules: Arc<Rules>,
    /// The same for an async copy body.
    pub(crate) copy_rules: Arc<Rules>,
}

impl<R> std::fmt::Debug for Brain<R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Brain").finish_non_exhaustive()
    }
}

impl<R: Resolver + 'static> Brain<R> {
    /// The shared state for one filter config, for a host that runs each
    /// stream on one thread (Envoy's workers): the capture budget is one
    /// per thread, with no lock.
    pub fn new(
        cache: Cache,
        resolver: Arc<R>,
        spawner: Arc<dyn Spawn>,
        clock: Arc<dyn Clock>,
        settings: Settings,
    ) -> Arc<Self> {
        let home = crate::budget::Home::Worker;
        Self::build(cache, resolver, spawner, clock, settings, home)
    }

    pub(crate) fn build(
        cache: Cache,
        resolver: Arc<R>,
        spawner: Arc<dyn Spawn>,
        clock: Arc<dyn Clock>,
        settings: Settings,
        budget: crate::budget::Home,
    ) -> Arc<Self> {
        Arc::new(Self {
            cache,
            resolver,
            spawner,
            clock,
            settings,
            budget,
            write_rules: Arc::new(Rules::turbopuffer_write()),
            copy_rules: Arc::new(Rules::turbopuffer_async_copy()),
        })
    }

    /// The cache, for its counters.
    #[must_use]
    pub fn cache(&self) -> &Cache {
        &self.cache
    }

    pub(crate) fn clock_now(&self) -> Timestamp {
        self.clock.now()
    }

    /// Wake a stream once `delay` has passed.
    pub(crate) fn wake_after(&self, delay: std::time::Duration, resume: Box<dyn crate::Resume>) {
        self.spawner.wake_after(delay, resume);
    }

    /// Resolve `req` on the runtime and wake the stream with the answer.
    pub(crate) fn spawn_resolve(
        &self,
        req: ResolveRequest,
        tx: oneshot::Sender<Answer>,
        resume: Box<dyn crate::Resume>,
    ) {
        let reply = crate::wake::Reply {
            tx: Some(tx),
            resume: Some(resume),
        };
        let (cache, resolver) = (self.cache.clone(), Arc::clone(&self.resolver));
        self.spawner.spawn(Box::pin(async move {
            reply.send(cache.resolve(&*resolver, req).await);
        }));
    }

    /// A filter for one new stream.
    #[must_use]
    pub fn filter(self: &Arc<Self>) -> Filter<R> {
        Filter {
            brain: Arc::clone(self),
            state: State::Start,
            body: None,
            capture: None,
            ended: false,
        }
    }
}

pub(crate) struct Routed {
    pub(crate) route: Route,
    pub(crate) grant: Arc<CachedGrant>,
    pub(crate) cache: CacheResult,
    pub(crate) buffering: bool,
}

pub(crate) enum State {
    Start,
    Resolving {
        answer: oneshot::Receiver<Answer>,
        headers: RequestHeaders,
        started: Timestamp,
    },
    Routed(Routed),
    Done,
}

/// One stream's filter.
pub struct Filter<R> {
    pub(crate) brain: Arc<Brain<R>>,
    pub(crate) state: State,
    /// A scanned route's scanner, boxed: inline, it costs every query hit
    /// more than the box costs a write (ADR 0025, P12.12).
    pub(crate) body: Option<Box<Body>>,
    /// A captured request's stream to the bridge (ADR 0031).
    pub(crate) capture: Option<Box<crate::capture::Capture>>,
    /// The client has sent the whole request: end of stream or trailers.
    pub(crate) ended: bool,
}

impl<R> std::fmt::Debug for Filter<R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = match self.state {
            State::Start => "start",
            State::Resolving { .. } => "resolving",
            State::Routed(_) => "routed",
            State::Done => "done",
        };
        f.debug_struct("Filter")
            .field("state", &state)
            .finish_non_exhaustive()
    }
}

fn resolve_request(headers: &RequestHeaders, c: &Classified<'_>) -> ResolveRequest {
    ResolveRequest {
        headers: headers.to_resolve_headers(),
        logical_namespace: c.namespace.map(|n| n.to_owned()),
        route: c.route,
        request_id: headers.get_str("x-request-id").map(str::to_owned),
    }
}

/// Write the routing decision into the request headers.
pub(crate) fn apply(
    a: &mut impl EnvoyActions,
    headers: &RequestHeaders,
    new_path: &str,
    grant: &CachedGrant,
    c: &Classified<'_>,
    physical: Option<&tpx_core::PhysicalNamespace>,
) {
    for (name, _) in headers.iter().filter(|(n, _)| n.starts_with(OWN_PREFIX)) {
        if let Ok(name) = std::str::from_utf8(name) {
            a.remove_request_header(name);
        }
    }
    a.set_request_header(":path", new_path.as_bytes());
    a.set_request_header(TENANT_HEADER, grant.tenant().as_str().as_bytes());
    if let (Some(ns), Some(phys)) = (c.namespace, physical) {
        a.set_request_header(LOGICAL_HEADER, ns.as_str().as_bytes());
        a.set_request_header(PHYSICAL_HEADER, phys.as_str().as_bytes());
    }
    a.set_request_header(CLUSTER_HEADER, grant.grant().region.as_str().as_bytes());
    if c.route.is_captured() {
        a.set_request_header(ROUTE_HEADER, c.route.as_str().as_bytes());
    }
}

impl<R: Resolver + 'static> Filter<R> {
    /// Whether the stream is waiting on a resolve.
    #[must_use]
    pub fn is_resolving(&self) -> bool {
        matches!(self.state, State::Resolving { .. })
    }

    /// The route the request was forwarded on, once it is routed: `None`
    /// before the decision, after a local reply, or for a request that
    /// matched no route. A backend that must ask for body or response
    /// phases up front (ext_proc's mode override) reads it.
    #[must_use]
    pub fn routed_on(&self) -> Option<Route> {
        match &self.state {
            State::Routed(r) => Some(r.route),
            _ => None,
        }
    }

    pub(crate) fn decision_header(&self) -> bool {
        self.brain.settings.decision_header
    }

    pub(crate) fn routed(&mut self) -> Option<&mut Routed> {
        match &mut self.state {
            State::Routed(r) => Some(r),
            _ => None,
        }
    }

    /// Answer locally. The reply is the last call: sent outside a filter
    /// callback (from `on_scheduled`), it can end the stream and free this
    /// filter before it returns, so nothing may touch `self` or Envoy after.
    pub(crate) fn reply(
        &mut self,
        a: &mut impl EnvoyActions,
        route: Option<Route>,
        code: ErrorCode,
    ) -> HeadersStatus {
        self.drop_capture(a);
        self.state = State::Done;
        self.body = None;
        a.metric(Metric::Request {
            route,
            outcome: Outcome::Replied(code),
        });
        a.send_local_reply(local_reply(code));
        HeadersStatus::Stop
    }

    /// The request header phase. `end_of_stream` means the request has no
    /// body.
    pub fn on_request_headers(
        &mut self,
        a: &mut impl EnvoyActions,
        end_of_stream: bool,
    ) -> HeadersStatus {
        if !matches!(self.state, State::Start) {
            return HeadersStatus::Continue;
        }
        self.ended = end_of_stream;
        let headers = a.request_headers();
        let Some(c) = classified(&headers, &self.brain.settings.pass_through) else {
            return self.reply(a, None, ErrorCode::RouteNotSupported);
        };
        if c.route.scans_body() {
            // The scanner reads JSON, never a compressed body (ADR 0010).
            // Every value counts: a second header must not slip past.
            if headers.iter().any(|(n, v)| {
                n == b"content-encoding" && !v.trim_ascii().eq_ignore_ascii_case(b"identity")
            }) {
                return self.reply(a, Some(c.route), ErrorCode::CompressedBodyNotSupported);
            }
            // Every scanned route needs a JSON object.
            if end_of_stream {
                return self.reply(a, Some(c.route), ErrorCode::InvalidBody);
            }
        }
        let brain = Arc::clone(&self.brain);
        match brain.cache.lookup(c.route, c.namespace, &headers) {
            Lookup::Fresh(grant) => self.route(a, &headers, &c, grant, CacheResult::Hit),
            Lookup::Stale { grant, refresh } => {
                if let Some(ticket) = refresh {
                    let req = resolve_request(&headers, &c);
                    let (cache, resolver) = (brain.cache.clone(), Arc::clone(&brain.resolver));
                    brain.spawner.spawn(Box::pin(async move {
                        cache.refresh(&*resolver, req, ticket).await;
                    }));
                }
                self.route(a, &headers, &c, grant, CacheResult::Stale)
            }
            Lookup::Refused(_) => self.reply(a, Some(c.route), ErrorCode::TenantRefused),
            Lookup::Miss => {
                let (tx, rx) = oneshot::channel();
                brain.spawn_resolve(resolve_request(&headers, &c), tx, a.resumer());
                self.state = State::Resolving {
                    answer: rx,
                    headers,
                    started: brain.clock.now(),
                };
                HeadersStatus::Stop
            }
        }
    }

    /// The resume after a header miss, a source miss or a capture timer,
    /// on the stream's worker.
    pub fn on_scheduled(&mut self, a: &mut impl EnvoyActions) {
        if self.waits_on_source() {
            self.resume_source(a);
            return;
        }
        if self.capture.is_some() {
            self.capture_wake(a);
            return;
        }
        let State::Resolving {
            mut answer,
            headers,
            started,
        } = std::mem::replace(&mut self.state, State::Done)
        else {
            return;
        };
        let elapsed = self.brain.clock.now().saturating_since(started);
        a.metric(Metric::ResolverLatency(elapsed));
        let Some(c) = classified(&headers, &self.brain.settings.pass_through) else {
            self.reply(a, None, ErrorCode::RouteNotSupported);
            return;
        };
        // Each arm's last call may end the stream (see `reply`), so nothing
        // follows it.
        let got = answer.try_recv();
        a.metric(Metric::ResolverOutcome(resolve_outcome(&got)));
        match got {
            Ok(Ok(grant)) => {
                if self.route(a, &headers, &c, grant, CacheResult::Miss) == HeadersStatus::Continue
                    && matches!(self.advance(a, BodyPart::Buffered), Step::Continue)
                {
                    a.continue_decoding();
                }
            }
            Ok(Err(e)) => {
                self.reply(a, Some(c.route), e.code());
            }
            Err(_) => {
                self.reply(a, Some(c.route), ErrorCode::ResolverUnavailable);
            }
        }
    }
}

#[cfg(test)]
#[path = "filter_tests.rs"]
pub(crate) mod tests;

#[cfg(test)]
#[path = "filter_cred_tests.rs"]
mod cred_tests;

#[cfg(test)]
#[path = "body_tests.rs"]
mod body_tests;

#[cfg(test)]
#[path = "source_tests.rs"]
mod source_tests;

#[cfg(test)]
#[path = "route_header_tests.rs"]
mod route_header_tests;
