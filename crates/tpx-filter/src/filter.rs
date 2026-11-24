//! The per-request state machine: `Start -> Resolving -> Routed -> Done`.
//!
//! A hit decides on the worker and continues. A miss spawns the cache's
//! singleflight resolve, returns `Stop`, and finishes in
//! [`Filter::on_scheduled`] once the resume handle fires (ADR 0016).

use std::sync::Arc;

use tokio::sync::oneshot;
use tpx_cache::{Cache, CachedGrant, Lookup};
use tpx_core::{
    Clock, Credential, ErrorCode, ResolveError, ResolveRequest, Resolver, Route, Timestamp,
};
use tpx_json::Rules;
use tpx_route::{Classified, classify, local_reply};

use crate::actions::{CacheResult, EnvoyActions, HeadersStatus, Metric, Outcome, Spawn};
use crate::body::Body;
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
    /// What a scanned body may not carry and which sources it maps.
    pub(crate) rules: Arc<Rules>,
}

impl<R> std::fmt::Debug for Brain<R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Brain").finish_non_exhaustive()
    }
}

impl<R: Resolver + 'static> Brain<R> {
    /// The shared state for one filter config.
    pub fn new(
        cache: Cache,
        resolver: Arc<R>,
        spawner: Arc<dyn Spawn>,
        clock: Arc<dyn Clock>,
        settings: Settings,
    ) -> Arc<Self> {
        Arc::new(Self {
            cache,
            resolver,
            spawner,
            clock,
            settings,
            rules: Arc::new(Rules::turbopuffer_write()),
        })
    }

    /// The cache, for its counters.
    #[must_use]
    pub fn cache(&self) -> &Cache {
        &self.cache
    }

    /// A filter for one new stream.
    #[must_use]
    pub fn filter(self: &Arc<Self>) -> Filter<R> {
        Filter {
            brain: Arc::clone(self),
            state: State::Start,
            ended: false,
        }
    }
}

pub(crate) struct Routed {
    pub(crate) route: Route,
    pub(crate) grant: Arc<CachedGrant>,
    pub(crate) cache: CacheResult,
    pub(crate) buffering: bool,
    /// The scanner, on a scanned route.
    pub(crate) body: Option<Box<Body>>,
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
fn apply(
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
}

fn classified(headers: &RequestHeaders) -> Option<Classified<'_>> {
    classify(headers.get_str(":method")?, headers.get_str(":path")?)
}

impl<R: Resolver + 'static> Filter<R> {
    /// Whether the stream is waiting on a resolve.
    #[must_use]
    pub fn is_resolving(&self) -> bool {
        matches!(self.state, State::Resolving { .. })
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
    fn reply(
        &mut self,
        a: &mut impl EnvoyActions,
        route: Option<Route>,
        code: ErrorCode,
    ) -> HeadersStatus {
        self.state = State::Done;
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
        let Some(c) = classified(&headers) else {
            return self.reply(a, None, ErrorCode::RouteNotSupported);
        };
        // Every scanned route needs a JSON object.
        if c.route.scans_body() && end_of_stream {
            return self.reply(a, Some(c.route), ErrorCode::InvalidBody);
        }
        let brain = Arc::clone(&self.brain);
        match brain.cache.lookup(c.namespace, &headers) {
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
                let req = resolve_request(&headers, &c);
                let (tx, rx) = oneshot::channel();
                let reply = crate::wake::Reply {
                    tx: Some(tx),
                    resume: Some(a.resumer()),
                };
                let (cache, resolver) = (brain.cache.clone(), Arc::clone(&brain.resolver));
                brain.spawner.spawn(Box::pin(async move {
                    reply.send(cache.resolve(&*resolver, req).await);
                }));
                self.state = State::Resolving {
                    answer: rx,
                    headers,
                    started: brain.clock.now(),
                };
                HeadersStatus::Stop
            }
        }
    }

    /// The resume after a miss, on the stream's worker.
    pub fn on_scheduled(&mut self, a: &mut impl EnvoyActions) {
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
        let Some(c) = classified(&headers) else {
            self.reply(a, None, ErrorCode::RouteNotSupported);
            return;
        };
        // Each arm's last call may end the stream (see `reply`), so nothing
        // follows it.
        match answer.try_recv() {
            Ok(Ok(grant)) => {
                if self.route(a, &headers, &c, grant, CacheResult::Miss) == HeadersStatus::Continue
                    && (!c.route.scans_body() || self.scan_held(a))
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

    /// Apply `grant` to the request and continue, or reply.
    fn route(
        &mut self,
        a: &mut impl EnvoyActions,
        headers: &RequestHeaders,
        c: &Classified<'_>,
        grant: Arc<CachedGrant>,
        cache: CacheResult,
    ) -> HeadersStatus {
        let route = c.route;
        let g = grant.grant();
        if !g.permissions.permits(route) {
            return self.reply(a, Some(route), ErrorCode::OperationNotPermitted);
        }
        let path = headers.get_str(":path").unwrap_or_default();
        let rewritten = if route == Route::List {
            g.list_prefix()
                .ok()
                .and_then(|p| tpx_route::rewrite_list_path(path, p))
                .map(|p| (p, None))
        } else {
            g.physical_for(route).ok().and_then(|phys| {
                tpx_route::rewrite_path(route, path, phys).map(|p| (p, Some(phys)))
            })
        };
        let Some((new_path, physical)) = rewritten else {
            return self.reply(a, Some(route), ErrorCode::InvalidGrant);
        };
        let brain = Arc::clone(&self.brain);
        let key = match &g.upstream {
            Credential::ApiKey(k) => k.expose().as_bytes(),
            Credential::SecretRef(name) => brain
                .settings
                .credentials
                .get(name)
                .map_or(&[][..], |k| k.expose().as_bytes()),
        };
        // A ref the config does not hold, or an empty key, is a grant this
        // proxy cannot serve: never forward without the tenant's key.
        if key.is_empty() {
            return self.reply(a, Some(route), ErrorCode::InvalidGrant);
        }
        for name in &brain.settings.strip {
            a.remove_request_header(name);
        }
        a.set_filter_state(CREDENTIAL_STATE, key);
        if route.maps_response() {
            // The response is mapped as bytes; a compressed one could not be
            // (ADR 0023).
            a.remove_request_header("accept-encoding");
        }
        let body = route.scans_body().then(|| {
            // The scanned body may change length (ADR 0010).
            a.remove_request_header("content-length");
            Body::new(&brain.rules, g, &brain.settings.context_field)
        });
        apply(a, headers, &new_path, &grant, c, physical);
        a.clear_route_cache();
        a.metric(Metric::Request {
            route: Some(route),
            outcome: Outcome::Routed(cache),
        });
        self.state = State::Routed(Routed {
            route,
            grant,
            cache,
            buffering: false,
            body,
        });
        HeadersStatus::Continue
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
