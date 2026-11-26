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
    immediate(reply.status, reply.content_type, reply.body.as_bytes(), &[])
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
mod tests {
    use super::*;

    fn hv(k: &str, raw: &[u8], v: &str) -> HeaderValue {
        HeaderValue {
            key: k.into(),
            value: v.into(),
            raw_value: raw.to_vec(),
        }
    }

    #[test]
    fn raw_values_are_read_and_the_old_field_is_a_fallback() {
        let map = HeaderMap {
            headers: vec![hv(":path", b"/a", ""), hv("X-Old", b"", "v")],
        };
        let h = request_headers(Some(&map));
        assert_eq!(h.get(":path"), Some(&b"/a"[..]));
        assert_eq!(h.get("x-old"), Some(&b"v"[..]));
        assert!(request_headers(None).is_empty());
        let r = response_headers(Some(&map));
        assert_eq!(&*r[1].0, "x-old");
        assert!(response_headers(None).is_empty());
    }

    #[test]
    fn sets_go_out_as_raw_overwrites_and_no_ops_are_dropped() {
        let ops: Vec<Op> = vec![
            (":path".into(), Some(b"/same".to_vec())),
            ("x-new".into(), Some(b"v".to_vec())),
            ("absent".into(), None),
            ("present".into(), None),
            ("twice".into(), Some(b"a".to_vec())),
        ];
        let orig = |n: &str| match n {
            ":path" => (1, Some(&b"/same"[..])),
            "present" => (1, Some(&b"x"[..])),
            "twice" => (2, Some(&b"a"[..])),
            _ => (0, None),
        };
        let m = mutation(&ops, orig).unwrap();
        let set: Vec<_> = m
            .set_headers
            .iter()
            .map(|o| o.header.as_ref().unwrap())
            .collect();
        assert_eq!(set.len(), 2);
        assert_eq!(
            (set[0].key.as_str(), &set[0].raw_value[..]),
            ("x-new", &b"v"[..])
        );
        assert!(set[0].value.is_empty());
        assert_eq!(set[1].key, "twice", "two values become one");
        assert_eq!(
            m.set_headers[0].append_action,
            i32::from(HeaderAppendAction::OverwriteIfExistsOrAdd)
        );
        assert_eq!(m.remove_headers, ["present"]);
        assert!(mutation(&ops[..1], orig).is_none());
    }

    #[test]
    fn a_local_reply_keeps_status_type_body_and_details() {
        let r = tpx_route::local_reply(tpx_core::ErrorCode::TenantRefused);
        let i = local_reply(&r);
        assert_eq!(i.status.unwrap().code, 403);
        assert_eq!(i.body, r.body.as_bytes());
        assert_eq!(i.details, "tpx_local_reply");
        let h = i.headers.unwrap();
        assert_eq!(h.set_headers.len(), 1);
        let extra: Vec<Op> = vec![
            ("x-tpx-decision".into(), Some(b"d".to_vec())),
            (":status".into(), Some(b"502".to_vec())),
            ("content-type".into(), Some(b"text/plain".to_vec())),
            ("gone".into(), None),
        ];
        let i = immediate(502, "application/json", b"{}", &extra);
        let keys: Vec<_> = i
            .headers
            .unwrap()
            .set_headers
            .into_iter()
            .map(|o| o.header.unwrap().key)
            .collect();
        assert_eq!(keys, ["content-type", "x-tpx-decision"]);
    }

    #[test]
    fn a_query_needs_no_override_unless_the_decision_header_is_on() {
        assert_eq!(mode_for(Some(Route::Query), false, false), None);
        assert_eq!(mode_for(None, true, false), None);
        let m = mode_for(Some(Route::Query), true, false).unwrap();
        assert_eq!(m.response_header_mode, i32::from(HeaderSendMode::Send));
        assert_eq!(m.request_body_mode, i32::from(BodySendMode::None));
        assert_eq!(m.response_body_mode, i32::from(BodySendMode::None));
    }

    #[test]
    fn a_write_streams_its_body_and_a_list_buffers_its_response() {
        let w = mode_for(Some(Route::Write), false, false).unwrap();
        assert_eq!(w.request_body_mode, i32::from(BodySendMode::Streamed));
        assert_eq!(w.request_trailer_mode, i32::from(HeaderSendMode::Send));
        assert_eq!(w.response_header_mode, i32::from(HeaderSendMode::Skip));
        let l = mode_for(Some(Route::List), false, false).unwrap();
        assert_eq!(l.response_body_mode, i32::from(BodySendMode::Buffered));
        assert_eq!(l.response_header_mode, i32::from(HeaderSendMode::Send));
        assert_eq!(l.request_body_mode, i32::from(BodySendMode::None));
        // Never DEFAULT, which Envoy reads as SEND for headers.
        for m in allowed_modes() {
            assert_ne!(m.response_header_mode, i32::from(HeaderSendMode::Default));
            assert_ne!(m.request_trailer_mode, i32::from(HeaderSendMode::Default));
            assert_ne!(m.response_trailer_mode, i32::from(HeaderSendMode::Default));
        }
    }

    /// P17-AC5: a captured request streams its body to the brain, which
    /// sends it on to the bridge, and sends its response headers, whose
    /// status ends the capture stream.
    #[test]
    fn p17_ac5_a_captured_request_streams_its_body_and_sends_its_response_headers() {
        for route in [Route::Write, Route::UpdateSchema, Route::DeleteNamespace] {
            let m = mode_for(Some(route), false, true).unwrap();
            assert_eq!(m.request_body_mode, i32::from(BodySendMode::Streamed));
            assert_eq!(m.request_trailer_mode, i32::from(HeaderSendMode::Send));
            assert_eq!(m.response_header_mode, i32::from(HeaderSendMode::Send));
            assert_eq!(m.response_body_mode, i32::from(BodySendMode::None));
        }
    }

    /// P17-AC2: a request asking for an asynchronous answer sends its
    /// response headers, so the `Location` of its `202` is mapped even with
    /// the decision header off; an ordinary write does not pay for it.
    #[test]
    fn p17_ac2_an_async_request_sends_its_response_headers() {
        assert!(prefers_async(Some(b"respond-async")));
        assert!(prefers_async(Some(b"wait=5, Respond-Async")));
        assert!(!prefers_async(Some(b"return=minimal")));
        assert!(!prefers_async(None));
        let send = |route, async_reply| {
            mode_for(Some(route), async_reply, false)
                .unwrap()
                .response_header_mode
                == i32::from(HeaderSendMode::Send)
        };
        assert!(send(Route::Write, true));
        assert!(!send(Route::Write, false));
        // An async copy always answers 202.
        assert!(send(Route::AsyncCopy, false));
    }

    #[test]
    fn every_mode_asked_for_is_allowed() {
        let allowed = allowed_modes();
        for route in Route::ALL {
            for (decision, captured) in [(false, false), (true, false), (false, true), (true, true)]
            {
                // Only a captured route is ever captured.
                if captured && !route.is_captured() {
                    continue;
                }
                if let Some(m) = mode_for(Some(route), decision, captured) {
                    assert!(allowed.contains(&m), "{route:?} {decision} {captured}");
                }
            }
        }
    }

    fn yaml(m: &ProcessingMode) -> String {
        let h = |v: i32| {
            HeaderSendMode::try_from(v)
                .unwrap()
                .as_str_name()
                .to_owned()
        };
        let b = |v: i32| BodySendMode::try_from(v).unwrap().as_str_name().to_owned();
        format!(
            "{{ request_header_mode: {}, response_header_mode: {}, request_body_mode: {}, response_body_mode: {}, request_trailer_mode: {}, response_trailer_mode: {} }}",
            h(m.request_header_mode),
            h(m.response_header_mode),
            b(m.request_body_mode),
            b(m.response_body_mode),
            h(m.request_trailer_mode),
            h(m.response_trailer_mode),
        )
    }

    /// The bootstrap generator writes the allowed modes and the base mode
    /// by hand; they must be the ones this service asks for.
    #[test]
    fn the_bootstrap_allows_exactly_the_modes_asked_for() {
        let ours: Vec<String> = allowed_modes().iter().map(yaml).collect();
        assert_eq!(ours, tpx_testkit::envoy::ALLOWED_MODES);
        assert_eq!(
            yaml(&mode(false, false, false)),
            tpx_testkit::envoy::BASE_MODE
        );
    }
}
