//! Applying a grant to the request: permission, rewrite, credential, the
//! proxy's headers and, on a scanned route, the body scanner.

use std::cell::RefCell;
use std::sync::Arc;

use tpx_cache::CachedGrant;
use tpx_core::{Credential, ErrorCode, Resolver, Route};
use tpx_route::Classified;

use crate::RequestHeaders;
use crate::actions::{CacheResult, EnvoyActions, HeadersStatus, Metric, Outcome};
use crate::body::Body;
use crate::filter::{CREDENTIAL_STATE, Filter, Routed, State, apply};
use crate::pool::Pool;
use crate::sources::Sources;

impl<R: Resolver + 'static> Filter<R> {
    /// Apply `grant` to the request and continue, or reply.
    pub(crate) fn route(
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
        let mut new_path = PooledPath::take();
        let rewritten = rewrite(headers, route, g, &mut new_path.0);
        let physical = match rewritten {
            Rewritten::Namespace(p) => Some(p),
            Rewritten::List | Rewritten::PassThrough => None,
            Rewritten::Refused => {
                a.metric(Metric::GrantError("unroutable"));
                return self.reply(a, Some(route), ErrorCode::InvalidGrant);
            }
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
            a.metric(Metric::GrantError("no_credential"));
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
        if route.scans_body() {
            // The scanned body may change length (ADR 0010).
            a.remove_request_header("content-length");
            self.body = Some(brain.body(headers, &grant, route));
        }
        apply(a, headers, &new_path.0, &grant, c, physical);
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
        });
        if route.is_captured() && brain.settings.capture.is_some() {
            return self.begin_capture(a, headers);
        }
        HeadersStatus::Continue
    }
}

impl<R: Resolver + 'static> crate::Brain<R> {
    /// The scanner state for a scanned request under `grant`.
    pub(crate) fn body(
        &self,
        headers: &RequestHeaders,
        grant: &CachedGrant,
        route: Route,
    ) -> Box<Body> {
        let g = grant.grant();
        let sources = Sources::new(
            self.cache.clone(),
            headers.clone(),
            grant.tenant(),
            route,
            g.permissions.allow_copy_and_branch,
        );
        let (rules, member) = if route == Route::AsyncCopy {
            (&self.copy_rules, crate::encryption::ASYNC_COPY_MEMBER)
        } else {
            (&self.write_rules, crate::encryption::WRITE_MEMBER)
        };
        match &g.kms {
            Some(k) => {
                crate::encryption::with_member(member, k, &self.settings.context_field, |m| {
                    Box::new(Body::new(rules, Some(m), sources))
                })
            }
            None => Box::new(Body::new(rules, None, sources)),
        }
    }
}

/// What [`rewrite`] wrote: a path on one physical namespace, the list
/// path, a pass-through path unchanged, or nothing because the grant cannot
/// serve the request.
enum Rewritten<'g> {
    Namespace(&'g tpx_core::PhysicalNamespace),
    List,
    PassThrough,
    Refused,
}

/// Write the rewritten `:path` into `out`.
fn rewrite<'g>(
    headers: &RequestHeaders,
    route: Route,
    g: &'g tpx_core::Grant,
    out: &mut String,
) -> Rewritten<'g> {
    let path = headers.get_str(":path").unwrap_or_default();
    if route == Route::PassThrough {
        // Forwarded as sent (ADR 0030); it matched a rule and named no
        // namespace.
        out.push_str(path);
        return Rewritten::PassThrough;
    }
    if route == Route::List {
        let Some(p) = g
            .list_prefix()
            .ok()
            .and_then(|prefix| tpx_route::rewrite_list_path(path, prefix))
        else {
            return Rewritten::Refused;
        };
        out.push_str(&p);
        return Rewritten::List;
    }
    match g.physical_for(route) {
        Ok(phys) if tpx_route::rewrite_path_into(route, path, phys, out) => {
            Rewritten::Namespace(phys)
        }
        _ => Rewritten::Refused,
    }
}

thread_local! {
    static FREE_PATHS: RefCell<Vec<Vec<u8>>> = const { RefCell::new(Vec::new()) };
}
static PATHS: Pool<Vec<u8>> = Pool::new(&FREE_PATHS);

/// The rewritten `:path`, in a buffer from the worker's free list that goes
/// back to it once the header is set.
struct PooledPath(String);

impl PooledPath {
    fn take() -> Self {
        // An empty buffer is valid UTF-8 whatever its capacity.
        Self(String::from_utf8(PATHS.take(64)).unwrap_or_default())
    }
}

impl Drop for PooledPath {
    fn drop(&mut self) {
        PATHS.give(std::mem::take(&mut self.0).into_bytes());
    }
}
