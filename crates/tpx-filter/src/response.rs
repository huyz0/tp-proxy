//! The response phases. Every route but list and metadata passes through
//! untouched and unbuffered. A 2xx list or metadata response is buffered,
//! mapped back to logical names, and replaced by 502
//! `upstream_response_invalid` if it cannot be (ADR 0023).

use std::borrow::Cow;

use tpx_core::{ErrorCode, Resolver, Route};
use tpx_route::{CONTENT_TYPE, MapError, local_reply, map_list_response, map_metadata_response};

use crate::actions::{BodyStatus, EnvoyActions, HeadersStatus};
use crate::filter::{DECISION_HEADER, Filter, Routed};

/// `route=query; cache=hit; region=local`.
fn decision(r: &Routed) -> String {
    format!(
        "route={}; cache={}; region={}",
        r.route.as_str(),
        r.cache.as_str(),
        r.grant.grant().region.as_str()
    )
}

fn map<'b>(r: &Routed, body: &'b [u8]) -> Result<Cow<'b, [u8]>, MapError> {
    let g = r.grant.grant();
    if r.route == Route::List {
        let prefix = g.list_prefix().map_err(|_| MapError::InvalidBody)?;
        return map_list_response(body, prefix).map(Cow::Owned);
    }
    let physical = g.physical_for(r.route).map_err(|_| MapError::InvalidBody)?;
    let logical = r
        .grant
        .logical_namespace()
        .ok_or(MapError::InvalidBody)?
        .borrowed();
    map_metadata_response(body, physical, logical, g.list_prefix().ok())
}

impl<R: Resolver + 'static> Filter<R> {
    /// The response header phase. Adds the decision header when configured,
    /// and stops only to buffer a 2xx list or metadata body for mapping.
    pub fn on_response_headers(
        &mut self,
        a: &mut impl EnvoyActions,
        end_of_stream: bool,
    ) -> HeadersStatus {
        let with_decision = self.decision_header();
        let Some(r) = self.routed() else {
            return HeadersStatus::Continue;
        };
        if with_decision {
            a.set_response_header(DECISION_HEADER, decision(r).as_bytes());
        }
        let ok = a.response_status().is_some_and(|s| (200..300).contains(&s));
        if !r.route.maps_response() || end_of_stream || !ok {
            return HeadersStatus::Continue;
        }
        // The mapped body has another length.
        a.remove_response_header("content-length");
        r.buffering = true;
        HeadersStatus::Stop
    }

    /// The response body phase: passes through, or buffers until the end
    /// and replaces the body with its mapped form.
    pub fn on_response_body(
        &mut self,
        a: &mut impl EnvoyActions,
        end_of_stream: bool,
    ) -> BodyStatus {
        let Some(r) = self.routed() else {
            return BodyStatus::Continue;
        };
        if !r.buffering {
            return BodyStatus::Continue;
        }
        if !end_of_stream {
            return BodyStatus::Buffer;
        }
        finish(r, a);
        BodyStatus::Continue
    }

    /// The response trailer phase. Trailers end a buffered body that no
    /// body callback ended, so the mapping happens here; continuing without
    /// it would release the raw body, physical names included.
    pub fn on_response_trailers(&mut self, a: &mut impl EnvoyActions) -> HeadersStatus {
        if let Some(r) = self.routed()
            && r.buffering
        {
            finish(r, a);
        }
        HeadersStatus::Continue
    }
}

/// Replace a fully buffered list or metadata body by its mapped form, or by
/// 502 `upstream_response_invalid`.
fn finish(r: &mut Routed, a: &mut impl EnvoyActions) {
    r.buffering = false;
    let body = a.take_response_body();
    let encoded = a
        .response_header("content-encoding")
        .is_some_and(|v| !v.eq_ignore_ascii_case(b"identity"));
    let mapped = if encoded {
        Err(MapError::InvalidBody)
    } else {
        map(r, &body)
    };
    match mapped {
        Ok(m) => a.append_response_body(&m),
        Err(MapError::InvalidBody) => {
            let reply = local_reply(ErrorCode::UpstreamResponseInvalid);
            a.set_response_header(":status", reply.status.to_string().as_bytes());
            a.set_response_header("content-type", CONTENT_TYPE.as_bytes());
            a.remove_response_header("content-encoding");
            a.append_response_body(reply.body.as_bytes());
        }
    }
}

#[cfg(test)]
#[path = "response_tests.rs"]
mod tests;
