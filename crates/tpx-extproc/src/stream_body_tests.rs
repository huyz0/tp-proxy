//! The body phases through the stream: a mapped response, streamed
//! request chunks, the member in the first, a held copy source, trailers
//! and violations.

use serde_json::{Value, json};

use super::tests::{
    S, body, body_answers, headers, headers_answer, headers_with, immediate_of, member, msg,
    response_body, response_headers, rig, rig_with, set, sets, status_of, trailers,
};
use crate::pb::body_mutation::Mutation;
use crate::pb::processing_request::Request;
use crate::pb::processing_response::Response;
use crate::pb::{BodySendMode, HeaderSendMode, HttpTrailers, ProcessingRequest};
use tpx_core::Route;

#[tokio::test]
async fn a_write_streams_with_the_member_in_the_first_chunk_alone() {
    let rig = rig();
    let path = "/v2/namespaces/orders";
    let mut s = S::new(&rig);
    let out = s
        .call(headers_with(
            "POST",
            path,
            &[("x-tenant", "acme"), ("content-length", "40")],
            false,
        ))
        .await;
    let (c, r) = headers_answer(&out);
    let mode = r.mode_override.unwrap();
    assert_eq!(mode.request_body_mode, i32::from(BodySendMode::Streamed));
    assert_eq!(mode.request_trailer_mode, i32::from(HeaderSendMode::Send));
    assert_eq!(mode.response_header_mode, i32::from(HeaderSendMode::Skip));
    assert!(
        c.header_mutation
            .as_ref()
            .unwrap()
            .remove_headers
            .iter()
            .any(|h| h == "content-length")
    );
    let rows = br#"{"upsert_rows":[{"id":1},{"id":2}]}"#;
    let (head, tail) = rows.split_at(20);
    let mut answers = body_answers(&s.send(body(head, false)));
    answers.extend(body_answers(&s.send(body(tail, true))));
    assert_eq!(answers.len(), 2);
    let first = answers[0]
        .clone()
        .expect("the first chunk carries the member");
    assert_eq!(answers[1], None, "later chunks are not copied");
    let mut sent = first;
    sent.extend_from_slice(tail);
    let want = format!(
        "{{{},{}",
        member("acme"),
        std::str::from_utf8(&rows[1..]).unwrap()
    );
    assert_eq!(String::from_utf8(sent).unwrap(), want);
}

#[tokio::test]
async fn without_kms_no_chunk_is_copied_and_trailers_end_the_body() {
    let rig = rig();
    let mut s = S::new(&rig);
    s.call(headers(
        "POST",
        "/v2/namespaces/orders",
        "nokms-acme",
        false,
    ))
    .await;
    let rows = br#"{"upsert_rows":[{"id":1}]}"#;
    assert_eq!(body_answers(&s.send(body(&rows[..5], false))), [None]);
    assert_eq!(body_answers(&s.send(body(&rows[5..], false))), [None]);
    let out = s.send(trailers());
    assert!(
        matches!(out[0].response, Some(Response::RequestTrailers(_))),
        "{out:?}"
    );
    // A body cut short is refused at the trailers.
    let mut s = S::new(&rig);
    s.call(headers(
        "POST",
        "/v2/namespaces/orders",
        "nokms-acme",
        false,
    ))
    .await;
    s.send(body(&rows[..5], false));
    assert_eq!(status_of(&s.send(trailers())), 400);
}

#[tokio::test]
async fn a_violation_mid_stream_is_an_immediate_400() {
    let rig = rig();
    let mut s = S::new(&rig);
    s.call(headers("POST", "/v2/namespaces/orders", "acme", false))
        .await;
    let out = s.send(body(br#"{"encryption":{"mode":"default"}}"#, true));
    assert_eq!(status_of(&out), 400);
    assert!(s.s.finished());
}

#[tokio::test]
async fn a_copy_source_miss_holds_the_chunks_and_answers_them_in_order() {
    let rig = rig();
    let mut s = S::new(&rig);
    s.call(headers("POST", "/v2/namespaces/dst", "nokms-acme", false))
        .await;
    let whole =
        br#"{"copy_from_namespace":{"source_namespace":"orders"},"upsert_rows":[{"id":1}]}"#;
    let (first, rest) = whole.split_at(56);
    let (second, third) = rest.split_at(10);
    assert!(s.send(body(first, false)).is_empty(), "the source misses");
    assert!(s.send(body(second, false)).is_empty(), "held behind it");
    assert!(s.send(body(third, false)).is_empty(), "and the last chunk");
    assert!(s.send(trailers()).is_empty(), "trailers wait too");
    let out = s.woken().await;
    assert_eq!(out.len(), 4, "{out:?}");
    let answers = body_answers(&out[..3]);
    assert_eq!(
        answers[1..],
        [Some(Vec::new()), Some(Vec::new())],
        "the later chunks are emptied"
    );
    assert!(matches!(
        out[3].response,
        Some(Response::RequestTrailers(_))
    ));
    let sent = String::from_utf8(answers[0].clone().unwrap()).unwrap();
    assert_eq!(
        sent,
        r#"{"copy_from_namespace":{"source_namespace":"t_nokms-acme__orders"},"upsert_rows":[{"id":1}]}"#
    );
}

#[tokio::test]
async fn a_cached_source_maps_without_a_hold() {
    let rig = rig();
    // The source is already cached, so it maps on the spot. A source is
    // cached under its write's route class (ADR 0033), so a write warms it.
    let mut warm = S::new(&rig);
    warm.call(headers(
        "POST",
        "/v2/namespaces/orders",
        "nokms-acme",
        false,
    ))
    .await;
    let mut s = S::new(&rig);
    s.call(headers("POST", "/v2/namespaces/dst", "nokms-acme", false))
        .await;
    let b = br#"{"copy_from_namespace":{"source_namespace":"orders"}}"#;
    let answers = body_answers(&s.send(body(b, true)));
    assert_eq!(
        String::from_utf8(answers[0].clone().unwrap()).unwrap(),
        r#"{"copy_from_namespace":{"source_namespace":"t_nokms-acme__orders"}}"#
    );
    assert_eq!(rig.resolver.calls(), 2, "the two writes' headers");
    assert_eq!(s.s.filter.routed_on(), Some(Route::Write));
}

#[tokio::test]
async fn a_source_in_another_tenant_is_refused_after_the_hold() {
    let rig = rig();
    let mut s = S::new(&rig);
    s.call(headers("POST", "/v2/namespaces/dst", "nokms-acme", false))
        .await;
    let b = br#"{"copy_from_namespace":{"source_namespace":"foreign-x"},"upsert_rows":[]}"#;
    assert!(s.send(body(b, true)).is_empty());
    let out = s.woken().await;
    assert_eq!(status_of(&out), 403);
}

#[tokio::test]
async fn a_list_buffers_its_response_and_maps_it_back() {
    let rig = rig();
    let mut s = S::new(&rig);
    let out = s.call(headers("GET", "/v1/namespaces", "acme", true)).await;
    let mode = headers_answer(&out).1.mode_override.unwrap();
    assert_eq!(mode.response_body_mode, i32::from(BodySendMode::Buffered));
    assert_eq!(mode.response_header_mode, i32::from(HeaderSendMode::Send));
    let out = s.send(response_headers("200", &[("content-length", "99")], false));
    let Some(Response::ResponseHeaders(h)) = &out[0].response else {
        panic!("{out:?}")
    };
    let mutation = h
        .response
        .as_ref()
        .unwrap()
        .header_mutation
        .as_ref()
        .unwrap();
    assert_eq!(mutation.remove_headers, ["content-length"]);
    let upstream = json!({"namespaces": [{"id": "t_acme__orders"}, {"id": "t_globex__x"}]});
    let out = s.send(response_body(&serde_json::to_vec(&upstream).unwrap()));
    let Some(Response::ResponseBody(b)) = &out[0].response else {
        panic!("{out:?}")
    };
    let Some(Mutation::Body(mapped)) = &b
        .response
        .as_ref()
        .unwrap()
        .body_mutation
        .as_ref()
        .unwrap()
        .mutation
    else {
        panic!()
    };
    let v: Value = serde_json::from_slice(mapped).unwrap();
    assert_eq!(v["namespaces"], json!([{"id": "orders"}]));
    // A trailer message, never asked for, is answered.
    let out = s.send(msg(Request::ResponseTrailers(HttpTrailers::default())));
    assert!(matches!(
        out[0].response,
        Some(Response::ResponseTrailers(_))
    ));
    assert!(s.send(ProcessingRequest::default()).is_empty());
}

#[tokio::test]
async fn an_error_list_passes_and_an_unreadable_one_is_an_immediate_502() {
    let rig = rig_with(true);
    let mut s = S::new(&rig);
    s.call(headers("GET", "/v1/namespaces", "acme", true)).await;
    s.send(response_headers("500", &[], false));
    let out = s.send(response_body(b"oops"));
    let Some(Response::ResponseBody(b)) = &out[0].response else {
        panic!("{out:?}")
    };
    assert_eq!(b.response.as_ref().unwrap().body_mutation, None);
    let mut s = S::new(&rig);
    s.call(headers("GET", "/v1/namespaces", "acme", true)).await;
    s.send(response_headers("200", &[], false));
    let out = s.send(response_body(b"not json"));
    let i = immediate_of(&out);
    assert_eq!(i.status.unwrap().code, 502);
    assert!(String::from_utf8_lossy(&i.body).contains("upstream_response_invalid"));
    let set_ = sets(i.headers.as_ref());
    assert_eq!(set(&set_, "content-type"), Some(tpx_route::CONTENT_TYPE));
    assert!(set(&set_, "x-tpx-decision").is_some(), "{set_:?}");
    assert!(s.s.finished());
}
