//! Applying a grant to the request: permission, rewrite, credential, the
//! proxy's headers and, on a scanned route, the body scanner.

use std::sync::Arc;

use tpx_cache::CachedGrant;
use tpx_core::{Credential, ErrorCode, Resolver, Route};
use tpx_route::Classified;

use crate::RequestHeaders;
use crate::actions::{CacheResult, EnvoyActions, HeadersStatus, Metric, Outcome};
use crate::filter::{CREDENTIAL_STATE, Filter, Routed, State, apply};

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
            brain.body(headers, &grant, route)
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
