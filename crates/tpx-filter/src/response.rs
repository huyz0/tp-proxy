//! The response phases. Every route but list and metadata passes through
//! untouched and unbuffered. A 2xx list or metadata response is buffered,
//! mapped back to logical names, and replaced by 502
//! `upstream_response_invalid` if it cannot be (ADR 0023).

use std::borrow::Cow;

use tpx_core::{ErrorCode, Resolver, Route};
use tpx_route::{
    CONTENT_TYPE, MapError, local_reply, map_list_response, map_location, map_metadata_response,
};

use crate::actions::{BodyStatus, CaptureMetric, EnvoyActions, HeadersStatus, Metric};
use crate::capture::Phase;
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

/// A 202's `Location` names the operation under the physical namespace:
/// the client polls it through the proxy, so it must name the logical one
/// (P17, H7 of the review). Read only on a 202.
fn logical_location(r: &Routed, a: &mut impl EnvoyActions) {
    let Some(loc) = a.response_header("location") else {
        return;
    };
    let (Ok(loc), Ok(physical), Some(logical)) = (
        std::str::from_utf8(&loc),
        r.grant.grant().physical_for(r.route),
        r.grant.logical_namespace(),
    ) else {
        return;
    };
    if let Some(mapped) = map_location(loc, physical, logical.borrowed()) {
        a.set_response_header("location", mapped.as_bytes());
    }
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
        if a.response_status() == Some(202) {
            logical_location(r, a);
        }
        let maps = r.route.maps_response();
        if self.capture_response(a) {
            return HeadersStatus::Stop;
        }
        let ok = a.response_status().is_some_and(|s| (200..300).contains(&s));
        if !maps || end_of_stream || !ok {
            return HeadersStatus::Continue;
        }
        // The mapped body has another length.
        a.remove_response_header("content-length");
        if let Some(r) = self.routed() {
            r.buffering = true;
        }
        HeadersStatus::Stop
    }

    /// The response body phase: passes through, or buffers until the end
    /// and replaces the body with its mapped form.
    pub fn on_response_body(
        &mut self,
        a: &mut impl EnvoyActions,
        end_of_stream: bool,
    ) -> BodyStatus {
        // Continue would release the held headers (P13.2).
        if self.capture_holds_response() {
            return BodyStatus::Buffer;
        }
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
        if self.capture_holds_response() {
            return HeadersStatus::Stop;
        }
        if let Some(r) = self.routed()
            && r.buffering
        {
            finish(r, a);
        }
        HeadersStatus::Continue
    }
}

impl<R: Resolver + 'static> Filter<R> {
    /// The upstream answered: send its status, and hold a 2xx for the
    /// acknowledgement. Returns whether the response is held.
    pub(crate) fn capture_response(&mut self, a: &mut impl EnvoyActions) -> bool {
        let Some(cap) = self.capture_mut() else {
            return false;
        };
        if cap.phase != Phase::Admitted || cap.status.is_some() {
            return cap.response_held;
        }
        let status = a.response_status().unwrap_or(0);
        cap.status = Some(status);
        let ok = (200..300).contains(&status);
        let Some(s) = cap.stream else {
            if ok {
                a.metric(Metric::Capture(CaptureMetric::Lost));
            }
            return false;
        };
        a.capture_trailers(s, status);
        cap.response_held = ok;
        if ok {
            self.wait_on_bridge(a);
        }
        ok
    }

    /// Whether the response is held for the acknowledgement.
    pub(crate) fn capture_holds_response(&mut self) -> bool {
        self.capture_mut().is_some_and(|c| c.response_held)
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
