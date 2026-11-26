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
    // P18-AC3: a 503 says when to retry.
    let r = tpx_route::local_reply(tpx_core::ErrorCode::CaptureUnavailable);
    let keys: Vec<_> = local_reply(&r)
        .headers
        .unwrap()
        .set_headers
        .into_iter()
        .map(|o| o.header.unwrap().key)
        .collect();
    assert_eq!(keys, ["content-type", "retry-after"]);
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
        for (decision, captured) in [(false, false), (true, false), (false, true), (true, true)] {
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
