use super::*;

fn actions() -> ExtProcActions {
    ExtProcActions::new(Arc::new(Notify::new()), Arc::new(Metrics::default()))
}

#[test]
fn only_the_last_change_to_a_header_goes_out() {
    let mut a = actions();
    a.set_request_header("x-a", b"1");
    a.remove_request_header("x-a");
    a.set_request_header("x-b", b"2");
    a.set_request_header("x-b", b"3");
    let ops: Vec<_> = a
        .request_ops
        .iter()
        .map(|(n, v)| (&**n, v.clone()))
        .collect();
    assert_eq!(ops, [("x-a", None), ("x-b", Some(b"3".to_vec()))]);
}

/// P17-AC5: the brain reads the headers as they will be forwarded, so a
/// capture stream carries the routed request's headers.
#[test]
fn the_request_headers_read_back_with_the_brains_changes() {
    let mut a = actions();
    a.load_request(RequestHeaders::from_pairs([
        (&b":path"[..], &b"/v2/namespaces/orders"[..]),
        (b"x-keep", b"1"),
        (b"x-gone", b"2"),
    ]));
    assert_eq!(
        a.request_headers().get(":path"),
        Some(&b"/v2/namespaces/orders"[..])
    );
    a.set_request_header(":path", b"/v2/namespaces/t_a__orders");
    a.set_request_header("x-tpx-tenant", b"a");
    a.remove_request_header("x-gone");
    let h = a.request_headers();
    assert_eq!(h.get(":path"), Some(&b"/v2/namespaces/t_a__orders"[..]));
    assert_eq!(h.get("x-tpx-tenant"), Some(&b"a"[..]));
    assert_eq!(h.get("x-keep"), Some(&b"1"[..]));
    assert_eq!(h.get("x-gone"), None);
    assert_eq!(h.len(), 3);
    assert_eq!(
        a.original(":path"),
        Some(&b"/v2/namespaces/orders"[..]),
        "the originals stay"
    );
}

#[test]
fn only_the_credential_state_is_kept() {
    let mut a = actions();
    a.set_filter_state("other", b"x");
    assert!(a.credential.is_none());
    a.set_filter_state(tpx_filter::CREDENTIAL_STATE, b"key");
    assert_eq!(a.credential.as_deref(), Some(&b"key"[..]));
}

#[test]
fn the_response_view_follows_changes_and_reads_the_status() {
    let mut a = actions();
    a.load_response(vec![
        (":status".into(), b"200".to_vec()),
        ("content-length".into(), b"5".to_vec()),
    ]);
    assert_eq!(a.response_status(), Some(200));
    a.remove_response_header("content-length");
    assert_eq!(a.response_header("content-length"), None);
    a.set_response_header("x-d", b"v");
    assert_eq!(a.response_header("x-d"), Some(b"v".to_vec()));
    a.set_response_header(":status", b"nope");
    assert_eq!(a.response_status(), None);
    a.remove_response_header("x-d");
    assert!(a.response_sets.iter().all(|(n, _)| &**n != "x-d"));
}

#[test]
fn a_taken_body_is_replaced_even_when_nothing_is_appended() {
    let mut a = actions();
    a.response_body = b"abc".to_vec();
    assert_eq!(a.take_response_body(), b"abc");
    assert_eq!(a.response_out.as_deref(), Some(&b""[..]));
    a.append_response_body(b"x");
    a.append_response_body(b"y");
    assert_eq!(a.response_out.as_deref(), Some(&b"xy"[..]));
}

#[test]
fn body_parts_are_viewed_and_replaced_separately() {
    let mut a = actions();
    let mut seen = Vec::new();
    a.with_request_body(BodyPart::Received, &mut |s| seen.push(s.len()));
    a.received.bytes = b"r".to_vec();
    a.buffered.bytes = b"bb".to_vec();
    a.with_request_body(BodyPart::Received, &mut |s| seen.push(s.concat().len()));
    a.with_request_body(BodyPart::Buffered, &mut |s| seen.push(s.concat().len()));
    assert_eq!(seen, [0, 1, 2]);
    a.replace_request_body(BodyPart::Buffered, b"new");
    assert!(a.buffered.changed && !a.received.changed);
    assert_eq!(a.buffered.bytes, b"new");
    a.replace_request_body(BodyPart::Received, b"");
    assert!(a.received.changed && a.received.bytes.is_empty());
}

#[test]
fn debug_names_no_values() {
    let mut a = actions();
    a.load_request(RequestHeaders::from_pairs([(
        &b"x-tenant"[..],
        &b"acme"[..],
    )]));
    a.set_filter_state(tpx_filter::CREDENTIAL_STATE, b"secret-key");
    let d = format!("{a:?}");
    assert!(
        d.contains("x-tenant") && !d.contains("acme") && !d.contains("secret-key"),
        "{d}"
    );
}

#[tokio::test]
async fn a_resume_before_the_wait_is_not_lost() {
    let wake = Arc::new(Notify::new());
    let mut a = ExtProcActions::new(Arc::clone(&wake), Arc::new(Metrics::default()));
    a.resumer().resume();
    tokio::time::timeout(std::time::Duration::from_secs(1), wake.notified())
        .await
        .unwrap();
    a.continue_decoding();
    a.clear_route_cache();
    assert!(a.continued && a.clear_route_cache);
}
