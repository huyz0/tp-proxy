use super::*;

// Keeps `expose()` out of the assertion macros (`xtask secrets`).
fn value_is(v: &SecretBytes, want: &[u8]) -> bool {
    v.expose() == want
}

#[test]
fn route_numbers_are_frozen_and_round_trip() {
    let want = [
        (Route::Write, 1),
        (Route::Query, 2),
        (Route::AsyncCopy, 3),
        (Route::ExplainQuery, 4),
        (Route::DeleteNamespace, 5),
        (Route::GetSchema, 6),
        (Route::UpdateSchema, 7),
        (Route::GetMetadata, 8),
        (Route::PatchMetadata, 9),
        (Route::HintCacheWarm, 10),
        (Route::Recall, 11),
        (Route::PollOperation, 12),
        (Route::List, 13),
    ];
    assert_eq!(want.len(), Route::ALL.len());
    for (route, n) in want {
        assert_eq!(route_to_proto(route) as i32, n, "{route}");
        assert_eq!(route_from_proto(n), Some(route));
    }
    assert_eq!(route_from_proto(0), None);
    assert_eq!(route_from_proto(14), None);
    assert_eq!(route_from_proto(-1), None);
}

fn core_request(route: Route, ns: Option<&str>) -> ResolveRequest {
    ResolveRequest {
        headers: vec![
            Header {
                name: "x-tenant".into(),
                value: SecretBytes::from(&b"acme"[..]),
            },
            Header {
                name: "authorization".into(),
                value: SecretBytes::from(&b"Bearer tok"[..]),
            },
        ],
        logical_namespace: ns.map(|n| LogicalNamespace::parse(n).unwrap()),
        route,
        request_id: Some("req-1".to_owned()),
    }
}

#[test]
fn requests_round_trip_through_the_proto() {
    let p = encode_request(core_request(Route::Query, Some("orders")));
    assert_eq!(p.route, proto::Route::Query as i32);
    assert_eq!(p.logical_namespace, "orders");
    assert_eq!(p.request_id, "req-1");
    assert_eq!(p.headers[1].name, "authorization");
    assert_eq!(&p.headers[1].value[..], b"Bearer tok");

    let back = decode_request(p).unwrap();
    assert_eq!(back.route, Route::Query);
    assert_eq!(back.logical_namespace.unwrap().as_str(), "orders");
    assert_eq!(back.request_id.as_deref(), Some("req-1"));
    assert!(value_is(&back.headers[0].value, b"acme"));

    let mut list = encode_request(ResolveRequest {
        request_id: None,
        ..core_request(Route::List, None)
    });
    assert!(list.logical_namespace.is_empty() && list.request_id.is_empty());
    list.headers[0].name = "X-Tenant".to_owned();
    let back = decode_request(list).unwrap();
    assert!(back.logical_namespace.is_none() && back.request_id.is_none());
    assert_eq!(&*back.headers[0].name, "x-tenant");
}

#[test]
fn requests_that_do_not_fit_their_route_are_refused() {
    let mut p = encode_request(core_request(Route::Query, Some("orders")));
    p.route = 0;
    assert_eq!(
        decode_request(p.clone()).unwrap_err(),
        DecodeRequestError::UnknownRoute
    );
    p.route = proto::Route::Query.into();
    p.logical_namespace.clear();
    assert_eq!(
        decode_request(p.clone()).unwrap_err(),
        DecodeRequestError::Namespace
    );
    p.logical_namespace = "a/b".to_owned();
    assert_eq!(
        decode_request(p.clone()).unwrap_err(),
        DecodeRequestError::Namespace
    );
    p.route = proto::Route::List.into();
    p.logical_namespace = "orders".to_owned();
    assert_eq!(
        decode_request(p).unwrap_err(),
        DecodeRequestError::Namespace
    );
    assert_eq!(
        DecodeRequestError::UnknownRoute.to_string(),
        "unknown route"
    );
}

#[test]
fn encoded_header_values_sit_over_a_wiping_owner() {
    let secret = SecretBytes::from(&b"Bearer tok"[..]);
    let b = wiped(&secret);
    assert_eq!(&b[..], b"Bearer tok");
    drop(b);
}
