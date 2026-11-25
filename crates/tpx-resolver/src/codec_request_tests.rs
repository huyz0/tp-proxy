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
        (Route::PassThrough, 14),
    ];
    assert_eq!(want.len(), Route::ALL.len());
    for (route, n) in want {
        assert_eq!(route_to_proto(route) as i32, n, "{route}");
        assert_eq!(route_from_proto(n), Some(route));
    }
    assert_eq!(route_from_proto(0), None);
    assert_eq!(route_from_proto(15), None);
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
fn the_wiping_owner_runs_when_the_last_bytes_is_dropped() {
    let before = WIPED.with(std::cell::Cell::get);
    let secret = SecretBytes::from(&b"Bearer tok"[..]);
    let b = wiped(&secret);
    let clone = b.clone();
    assert_eq!(&b[..], b"Bearer tok");
    drop(b);
    assert_eq!(
        WIPED.with(std::cell::Cell::get),
        before,
        "a clone still holds it"
    );
    drop(clone);
    assert_eq!(WIPED.with(std::cell::Cell::get), before + 1);
    let req = encode_request(core_request(Route::Query, Some("orders")));
    drop(req);
    assert_eq!(
        WIPED.with(std::cell::Cell::get),
        before + 3,
        "one per header"
    );
}

#[test]
fn responses_round_trip_through_the_proto() {
    use std::collections::BTreeMap;
    use std::time::Duration;
    let mk = |upstream, kms| Resolved {
        tenant: tpx_core::TenantId::parse("acme").unwrap(),
        key_headers: KeyHeaders::new(["x-tenant", ":authority"]).unwrap(),
        fingerprint_ttl: Duration::from_secs(30),
        grant: Grant {
            physical_namespace: Some(PhysicalNamespace::parse("t_acme__o").unwrap()),
            list_prefix: Some(ListPrefix::parse("t_acme__").unwrap()),
            region: Region::parse("local").unwrap(),
            upstream,
            kms,
            permissions: Permissions {
                allow_recall: true,
                ..Permissions::default()
            },
            ttl: Duration::from_secs(u64::from(u32::MAX) + 5),
        },
    };
    let ctx = BTreeMap::from([("k".to_owned(), "v".to_owned())]);
    let gcp = Kms::new(KmsProvider::Gcp, "projects/p/keys/k".to_owned(), ctx).unwrap();
    let aws = Kms::new(KmsProvider::Aws, "arn:k".to_owned(), BTreeMap::new()).unwrap();
    let key = Credential::ApiKey(SecretString::new("tpuf_k".to_owned()));
    for (upstream, kms) in [
        (key, Some(gcp)),
        (Credential::SecretRef("ref".to_owned()), Some(aws)),
        (Credential::SecretRef("ref".to_owned()), None),
    ] {
        let original = mk(upstream, kms);
        let p = encode_response(&original);
        assert_eq!(p.grant.as_ref().unwrap().ttl_seconds, u32::MAX, "saturates");
        let back = decode_response(p, Route::Query).unwrap();
        assert_eq!(back.tenant, original.tenant);
        assert_eq!(back.key_headers, original.key_headers);
        assert_eq!(back.fingerprint_ttl, original.fingerprint_ttl);
        assert_eq!(
            back.grant.physical_namespace,
            original.grant.physical_namespace
        );
        assert_eq!(back.grant.list_prefix, original.grant.list_prefix);
        assert_eq!(back.grant.kms, original.grant.kms);
        assert_eq!(back.grant.permissions, original.grant.permissions);
        assert!(same_credential(
            &back.grant.upstream,
            &original.grant.upstream
        ));
    }
}

// Keeps `expose()` out of the assertion macros (`xtask secrets`).
fn same_credential(a: &Credential, b: &Credential) -> bool {
    match (a, b) {
        (Credential::SecretRef(x), Credential::SecretRef(y)) => x == y,
        (Credential::ApiKey(x), Credential::ApiKey(y)) => x.expose() == y.expose(),
        _ => false,
    }
}
