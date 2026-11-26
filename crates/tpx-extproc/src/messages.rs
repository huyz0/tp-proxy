//! Converting between ext_proc messages and the brain's terms: header maps
//! in, header mutations, immediate responses and processing modes out.

use tpx_core::Route;
use tpx_filter::RequestHeaders;
use tpx_route::LocalReply;

use crate::actions::Op;
use crate::pb::{
    BodySendMode, HeaderAppendAction, HeaderMap, HeaderMutation, HeaderSendMode, HeaderValue,
    HeaderValueOption, ImmediateResponse, ProcessingMode,
};

/// A header's value: Envoy sends `raw_value`; `value` is the older field.
fn value(h: &HeaderValue) -> &[u8] {
    if h.raw_value.is_empty() {
        h.value.as_bytes()
    } else {
        &h.raw_value
    }
}

/// The request headers of a header map, in order.
pub(crate) fn request_headers(map: Option<&HeaderMap>) -> RequestHeaders {
    let headers = map.map_or(&[][..], |m| &m.headers[..]);
    RequestHeaders::from_pairs(headers.iter().map(|h| (h.key.as_bytes(), value(h))))
}

/// The response headers of a header map, names lowercased.
pub(crate) fn response_headers(map: Option<&HeaderMap>) -> Vec<(Box<str>, Vec<u8>)> {
    map.map_or(&[][..], |m| &m.headers[..])
        .iter()
        .map(|h| (h.key.to_ascii_lowercase().into(), value(h).to_vec()))
        .collect()
}

/// A set that replaces every value of `name`. The value goes in
/// `raw_value`: Envoy ignores `value` when `raw_value` is expected, and an
/// empty `:path` would follow (envoy-osproxy).
pub(crate) fn overwrite(name: &str, value: &[u8]) -> HeaderValueOption {
    HeaderValueOption {
        header: Some(HeaderValue {
            key: name.to_owned(),
            value: String::new(),
            raw_value: value.to_vec(),
        }),
        append_action: HeaderAppendAction::OverwriteIfExistsOrAdd.into(),
        ..HeaderValueOption::default()
    }
}

/// The mutation for `ops`, leaving out what would change nothing: a set to
/// the one value the header already has (so `:path` goes out only when it
/// changes, as envoy-osproxy learned) and a removal of a header that is
/// not there. `original(name)` gives the header's value count and first
/// value as Envoy sent it.
pub(crate) fn mutation<'a>(
    ops: impl IntoIterator<Item = &'a Op>,
    original: impl Fn(&str) -> (usize, Option<&'a [u8]>),
) -> Option<HeaderMutation> {
    let mut m = HeaderMutation::default();
    for (name, op) in ops {
        let (count, first) = original(name);
        match op {
            Some(v) if count == 1 && first == Some(v.as_slice()) => {}
            Some(v) => m.set_headers.push(overwrite(name, v)),
            None if count == 0 => {}
            None => m.remove_headers.push(name.to_string()),
        }
    }
    (!m.set_headers.is_empty() || !m.remove_headers.is_empty()).then_some(m)
}

/// The local reply as an `ImmediateResponse`, with `extra` headers (the
/// decision header, for a reply built in the response phase).
pub(crate) fn immediate(
    status: u16,
    content_type: &str,
    body: &[u8],
    extra: &[Op],
) -> ImmediateResponse {
    let mut headers = HeaderMutation::default();
    headers
        .set_headers
        .push(overwrite("content-type", content_type.as_bytes()));
    for (name, v) in extra {
        if let Some(v) = v
            && &**name != ":status"
            && &**name != "content-type"
        {
            headers.set_headers.push(overwrite(name, v));
        }
    }
    ImmediateResponse {
        status: Some(envoy_types::pb::envoy::r#type::v3::HttpStatus {
            code: i32::from(status),
        }),
        headers: Some(headers),
        body: body.to_vec(),
        grpc_status: None,
        details: "tpx_local_reply".into(),
    }
}

/// [`immediate`] for one of the brain's local replies.
pub(crate) fn local_reply(reply: &LocalReply) -> ImmediateResponse {
    let extra: Vec<Op> = reply
        .retry_after
        .map(|s| ("retry-after".into(), Some(s.as_bytes().to_vec())))
        .into_iter()
        .collect();
    immediate(
        reply.status,
        reply.content_type,
        reply.body.as_bytes(),
        &extra,
    )
}

/// The processing mode a routed request needs, or `None` when the
/// configured one (request headers alone) is enough.
///
/// A scanned route streams its request body and sends trailers, which end
/// the body. A mapped route (list, metadata) sends its response headers and
/// its whole response body. With `response_headers` (the decision header
/// is on, or the request asks for an asynchronous answer whose `202`
/// `Location` is mapped, H7), every routed request sends its response
/// headers. A captured request (ADR 0037)
/// streams its body, as a scanned one does, and sends its response
/// headers, whose status the bridge is told. Nothing else is asked for, so
/// a query costs one round trip (two with the decision header).
#[must_use]
pub fn mode_for(
    route: Option<Route>,
    response_headers: bool,
    captured: bool,
) -> Option<ProcessingMode> {
    let route = route?;
    let (scan, map) = (route.scans_body() || captured, route.maps_response());
    if !scan && !map && !response_headers {
        return None;
    }
    // An async copy always answers `202` with a `Location` to map.
    let location = route == Route::AsyncCopy;
    Some(mode(
        scan,
        map,
        map || response_headers || captured || location,
    ))
}

/// Whether a request's `prefer` header asks for an asynchronous answer:
/// turbopuffer then answers `202` with a `Location` the brain maps (H7).
/// Only such a request pays the response header round trip for it.
#[must_use]
pub fn prefers_async(prefer: Option<&[u8]>) -> bool {
    const ASYNC: &[u8] = b"respond-async";
    prefer.is_some_and(|v| {
        v.windows(ASYNC.len())
            .any(|w| w.eq_ignore_ascii_case(ASYNC))
    })
}

fn mode(scan: bool, map: bool, response_headers: bool) -> ProcessingMode {
    let send = |on: bool| {
        if on {
            HeaderSendMode::Send
        } else {
            HeaderSendMode::Skip
        }
    };
    ProcessingMode {
        request_header_mode: HeaderSendMode::Send.into(),
        response_header_mode: send(response_headers).into(),
        request_body_mode: if scan {
            BodySendMode::Streamed
        } else {
            BodySendMode::None
        }
        .into(),
        response_body_mode: if map {
            BodySendMode::Buffered
        } else {
            BodySendMode::None
        }
        .into(),
        request_trailer_mode: send(scan).into(),
        response_trailer_mode: HeaderSendMode::Skip.into(),
    }
}

/// Every mode [`mode_for`] can ask for, for the filter's
/// `allowed_override_modes`: Envoy refuses any other override.
#[must_use]
pub fn allowed_modes() -> Vec<ProcessingMode> {
    vec![
        mode(false, false, true),
        mode(true, false, false),
        mode(true, false, true),
        mode(false, true, true),
    ]
}

#[cfg(test)]
#[path = "messages_tests.rs"]
mod tests;
