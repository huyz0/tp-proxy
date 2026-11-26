//! List and metadata response mapping (P07.4).

use serde_json::{Value, json};

use crate::actions::{BodyStatus, EnvoyActions, HeadersStatus};
use crate::fake::FakeActions;
use crate::filter::tests::{query, rig, send};

fn json_of(body: &[u8]) -> Value {
    serde_json::from_slice(body).unwrap()
}

#[tokio::test]
async fn a_list_response_is_buffered_and_shows_only_the_tenants_names() {
    let rig = rig();
    let mut a = FakeActions::request(
        "GET",
        "/v1/namespaces",
        &[("x-tenant", "acme"), ("accept-encoding", "gzip")],
    );
    let mut f = send(&rig, &mut a).await;
    assert_eq!(a.header("accept-encoding"), None);
    let body = json!({"namespaces": [{"id": "t_acme__orders"}, {"id": "t_globex__orders"}]});
    a.respond(200, &[("content-length", "99")], &[]);
    assert_eq!(f.on_response_headers(&mut a, false), HeadersStatus::Stop);
    assert_eq!(a.response_header("content-length"), None);
    a.response_body = serde_json::to_vec(&body).unwrap();
    assert_eq!(f.on_response_body(&mut a, false), BodyStatus::Buffer);
    assert_eq!(f.on_response_body(&mut a, true), BodyStatus::Continue);
    assert_eq!(
        json_of(&a.response_body)["namespaces"],
        json!([{"id": "orders"}])
    );
    // Done buffering: later calls pass through.
    assert_eq!(f.on_response_body(&mut a, true), BodyStatus::Continue);
}

#[tokio::test]
async fn a_metadata_response_maps_the_physical_name_back() {
    let rig = rig();
    let mut a = FakeActions::request(
        "GET",
        "/v1/namespaces/orders/metadata",
        &[("x-tenant", "acme")],
    );
    let mut f = send(&rig, &mut a).await;
    a.respond(200, &[], &[]);
    assert_eq!(f.on_response_headers(&mut a, false), HeadersStatus::Stop);
    a.response_body = serde_json::to_vec(&json!({"id": "t_acme__orders", "rows": 3})).unwrap();
    f.on_response_body(&mut a, true);
    assert_eq!(
        json_of(&a.response_body),
        json!({"id": "orders", "rows": 3})
    );
}

#[tokio::test]
async fn an_unreadable_or_compressed_list_is_replaced_by_502() {
    for (headers, body) in [
        (vec![], &b"not json"[..]),
        (
            vec![("content-encoding", "gzip")],
            &b"{\"namespaces\":[]}"[..],
        ),
    ] {
        let rig = rig();
        let mut a = FakeActions::request("GET", "/v1/namespaces", &[("x-tenant", "acme")]);
        let mut f = send(&rig, &mut a).await;
        a.respond(200, &headers, &[]);
        f.on_response_headers(&mut a, false);
        a.response_body = body.to_vec();
        f.on_response_body(&mut a, true);
        assert_eq!(a.response_status(), Some(502));
        assert_eq!(a.response_header("content-encoding"), None);
        assert_eq!(
            json_of(&a.response_body)["error"]
                .as_str()
                .unwrap()
                .split(':')
                .next(),
            Some("upstream_response_invalid")
        );
    }
}

#[tokio::test]
async fn errors_empty_bodies_and_other_routes_pass_through_unbuffered() {
    let rig = rig();
    let mut a = FakeActions::request("GET", "/v1/namespaces", &[("x-tenant", "acme")]);
    let mut f = send(&rig, &mut a).await;
    a.respond(429, &[("content-length", "2")], b"{}");
    assert_eq!(
        f.on_response_headers(&mut a, false),
        HeadersStatus::Continue
    );
    assert_eq!(f.on_response_body(&mut a, true), BodyStatus::Continue);
    assert_eq!(a.response_body, b"{}");
    assert_eq!(a.response_header("content-length"), Some(b"2".to_vec()));

    let mut a = FakeActions::request("GET", "/v1/namespaces", &[("x-tenant", "acme")]);
    let mut f = send(&rig, &mut a).await;
    a.respond(200, &[], &[]);
    assert_eq!(f.on_response_headers(&mut a, true), HeadersStatus::Continue);

    let mut q = query("acme");
    let mut f = send(&rig, &mut q).await;
    q.respond(200, &[("content-length", "2")], b"{}");
    assert_eq!(
        f.on_response_headers(&mut q, false),
        HeadersStatus::Continue
    );
    assert_eq!(f.on_response_body(&mut q, false), BodyStatus::Continue);
    assert_eq!(q.response_header("content-length"), Some(b"2".to_vec()));

    // A local reply never reaches the response phases as routed.
    let mut r = FakeActions::request("GET", "/nope", &[]);
    let mut f = send(&rig, &mut r).await;
    r.respond(404, &[], &[]);
    assert_eq!(
        f.on_response_headers(&mut r, false),
        HeadersStatus::Continue
    );
    assert_eq!(f.on_response_body(&mut r, true), BodyStatus::Continue);
}

#[tokio::test]
async fn the_decision_header_names_route_cache_and_region_only_when_on() {
    use crate::filter::tests::{rig_with, settings};
    let mut on = settings();
    on.decision_header = true;
    let with = rig_with(tpx_testkit::FakeResolver::new(), on);
    for want in [
        "route=query; cache=miss; region=local",
        "route=query; cache=hit; region=local",
    ] {
        let mut a = query("acme");
        let mut f = send(&with, &mut a).await;
        a.respond(200, &[], b"{}");
        assert_eq!(
            f.on_response_headers(&mut a, false),
            HeadersStatus::Continue
        );
        assert_eq!(a.response_header_str("x-tpx-decision"), Some(want));
    }
    // Off by default; and a local reply is not a routed response.
    let off = rig();
    let mut a = query("acme");
    let mut f = send(&off, &mut a).await;
    a.respond(200, &[], b"{}");
    f.on_response_headers(&mut a, false);
    assert_eq!(a.response_header_str("x-tpx-decision"), None);
    let mut a = FakeActions::request("GET", "/nope", &[("x-tenant", "acme")]);
    let mut f = send(&with, &mut a).await;
    a.respond(404, &[], b"{}");
    f.on_response_headers(&mut a, false);
    assert_eq!(a.response_header_str("x-tpx-decision"), None);
}

#[tokio::test]
async fn trailers_hold_a_resolving_request_and_end_a_buffered_list() {
    let rig = rig();
    let mut a = query("acme");
    let mut f = rig.brain.filter();
    assert_eq!(f.on_request_headers(&mut a, false), HeadersStatus::Stop);
    assert_eq!(f.on_request_trailers(&mut a), HeadersStatus::Stop);
    rig.spawner.run().await;
    f.on_scheduled(&mut a);
    assert_eq!(f.on_request_trailers(&mut a), HeadersStatus::Continue);
    // Upstream ends a list body with trailers rather than end_of_stream.
    let mut a = FakeActions::request("GET", "/v1/namespaces", &[("x-tenant", "acme")]);
    let mut f = send(&rig, &mut a).await;
    a.respond(200, &[], &[]);
    assert_eq!(f.on_response_headers(&mut a, false), HeadersStatus::Stop);
    a.response_body =
        serde_json::to_vec(&json!({"namespaces": [{"id": "t_acme__a"}, {"id": "t_x__b"}]}))
            .unwrap();
    assert_eq!(f.on_response_body(&mut a, false), BodyStatus::Buffer);
    assert_eq!(f.on_response_trailers(&mut a), HeadersStatus::Continue);
    assert_eq!(
        json_of(&a.response_body)["namespaces"],
        json!([{"id": "a"}])
    );
    // Nothing buffered: trailers pass.
    assert_eq!(f.on_response_trailers(&mut a), HeadersStatus::Continue);
}

/// What a backend that must ask for the response phases up front reads.
#[tokio::test]
async fn the_route_is_known_once_routed_and_never_after_a_reply() {
    let rig = rig();
    let mut f = rig.brain.filter();
    let mut a = query("acme");
    assert_eq!(f.routed_on(), None, "nothing decided yet");
    f.on_request_headers(&mut a, false);
    assert_eq!(f.routed_on(), None, "still resolving");
    rig.spawner.run().await;
    f.on_scheduled(&mut a);
    assert_eq!(f.routed_on(), Some(tpx_core::Route::Query));
    let f = send(&rig, &mut query("refuse-x")).await;
    assert_eq!(f.routed_on(), None, "a local reply routes nothing");
}

/// P17-AC2: a 202's `Location` names the logical namespace, so the client
/// can poll the operation through the proxy; another status's is left.
#[tokio::test]
async fn p17_ac2_an_async_location_names_the_logical_namespace() {
    let rig = rig();
    let mut a = FakeActions::request(
        "POST",
        "/v1/namespaces/orders/_debug/recall",
        &[("x-tenant", "acme"), ("prefer", "respond-async")],
    );
    let mut f = send(&rig, &mut a).await;
    a.respond(
        202,
        &[("location", "/v1/namespaces/t_acme__orders/operations/tok")],
        &[],
    );
    assert_eq!(f.on_response_headers(&mut a, true), HeadersStatus::Continue);
    assert_eq!(
        a.response_header_str("location"),
        Some("/v1/namespaces/orders/operations/tok")
    );
    let mut a = FakeActions::request(
        "POST",
        "/v1/namespaces/orders/_debug/recall",
        &[("x-tenant", "acme")],
    );
    let mut f = send(&rig, &mut a).await;
    a.respond(303, &[("location", "/v1/namespaces/t_acme__orders/x")], &[]);
    f.on_response_headers(&mut a, true);
    assert_eq!(
        a.response_header_str("location"),
        Some("/v1/namespaces/t_acme__orders/x")
    );
}
