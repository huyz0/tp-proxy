use tpx_core::{Header, LogicalNamespace, Route, SecretBytes};

use super::*;

fn req(tenant: Option<&[u8]>, ns: Option<&str>) -> ResolveRequest {
    ResolveRequest {
        headers: tenant
            .map(|t| Header {
                name: TENANT_HEADER.into(),
                value: SecretBytes::from(t),
            })
            .into_iter()
            .collect(),
        logical_namespace: ns.map(|n| LogicalNamespace::parse(n).unwrap()),
        route: if ns.is_some() {
            Route::Query
        } else {
            Route::List
        },
        request_id: None,
    }
}

fn ok(tenant: &str, ns: Option<&str>) -> (Duration, Resolved) {
    let plan = prefix_plan(&req(Some(tenant.as_bytes()), ns));
    (plan.delay, plan.outcome.unwrap())
}

fn err(tenant: Option<&[u8]>) -> ResolveError {
    prefix_plan(&req(tenant, Some("orders")))
        .outcome
        .unwrap_err()
}

#[test]
fn an_ordinary_tenant_gets_the_full_grant() {
    let (delay, r) = ok("acme", Some("orders"));
    assert_eq!(delay, Duration::ZERO);
    assert_eq!(r.tenant.as_str(), "acme");
    let names: Vec<&str> = r.key_headers.names().iter().map(|n| &**n).collect();
    assert_eq!(names, ["x-tenant"]);
    assert_eq!(r.fingerprint_ttl, MOCK_TTL);
    let g = &r.grant;
    assert_eq!(
        g.physical_for(Route::Query).unwrap().as_str(),
        "t_acme__orders"
    );
    assert_eq!(g.list_prefix().unwrap().as_str(), "t_acme__");
    assert_eq!(g.region.as_str(), "local");
    assert!(matches!(&g.upstream, Credential::SecretRef(s) if s == MOCK_SECRET_REF));
    assert_eq!(g.permissions, Permissions::ALL);
    assert_eq!(g.ttl, MOCK_TTL);
    let kms = g.kms.as_ref().unwrap();
    assert_eq!(kms.provider(), KmsProvider::Aws);
    assert_eq!(kms.key_name(), "arn:aws:kms:local:000000000000:key/acme");
    assert_eq!(kms.encryption_context()["tenant"], "acme");
    assert!(g.validate().is_ok());
}

#[test]
fn list_gets_a_prefix_and_no_namespace() {
    let (_, r) = ok("acme", None);
    assert!(r.grant.physical_namespace.is_none());
    assert_eq!(r.grant.list_prefix().unwrap().as_str(), "t_acme__");
}

#[test]
fn shapes_drop_the_key_or_the_context() {
    let (_, r) = ok("nokms-acme", Some("o"));
    assert!(r.grant.kms.is_none());
    let (_, r) = ok("noctx-acme", Some("o"));
    assert!(r.grant.kms.unwrap().encryption_context().is_empty());
}

#[test]
fn slow_waits_then_answers_for_its_shape() {
    let (delay, r) = ok("slow-200-acme", Some("o"));
    assert_eq!(delay, Duration::from_millis(200));
    assert_eq!(r.tenant.as_str(), "slow-200-acme");
    assert!(r.grant.kms.is_some());
    let (delay, r) = ok("slow-5-nokms-acme", Some("o"));
    assert_eq!(delay, Duration::from_millis(5));
    assert!(r.grant.kms.is_none());
}

#[test]
fn region_picks_the_region_and_composes() {
    let (_, r) = ok("region-b-acme", Some("o"));
    assert_eq!(r.grant.region.as_str(), "b");
    assert_eq!(r.tenant.as_str(), "region-b-acme");
    assert!(r.grant.kms.is_some());
    let (delay, r) = ok("slow-3-region-eu-nokms-x", Some("o"));
    assert_eq!(delay, Duration::from_millis(3));
    assert_eq!(r.grant.region.as_str(), "eu");
    assert!(r.grant.kms.is_none());
    assert_eq!(ok("acme", None).1.grant.region.as_str(), "local");
    let (_, r) = ok("region-gcp-us-central1--acme", Some("o"));
    assert_eq!(r.grant.region.as_str(), "gcp-us-central1");
    assert!(r.grant.kms.is_some());
    let (_, r) = ok("ref-tpuf-prod--region-gcp-us-central1--acme", Some("o"));
    assert_eq!(r.grant.region.as_str(), "gcp-us-central1");
    assert!(matches!(&r.grant.upstream, Credential::SecretRef(s) if s == "tpuf-prod"));
}

#[test]
fn refusals_and_failures_by_prefix() {
    assert_eq!(err(None), ResolveError::Refused(Refusal::Unauthenticated));
    assert_eq!(
        err(Some(b"refuse-acme")),
        ResolveError::Refused(Refusal::PermissionDenied)
    );
    assert_eq!(
        err(Some(b"boom-acme")),
        ResolveError::Unavailable(Unavailable::NotConnected)
    );
    for bad in [
        &b"slow-x-acme"[..],
        b"slow-20",
        b"slow-20-",
        b"\xff",
        b"a c",
        b"a!b",
        b"region-b",
    ] {
        assert_eq!(
            err(Some(bad)),
            ResolveError::Refused(Refusal::InvalidArgument),
            "{bad:?}"
        );
    }
    let long = "a".repeat(126);
    assert_eq!(
        err(Some(long.as_bytes())),
        ResolveError::Refused(Refusal::InvalidArgument)
    );
}

#[test]
fn source_namespaces_can_be_unmapped_down_or_another_tenants() {
    let refused = prefix_plan(&req(Some(b"acme"), Some("unmapped-x")));
    assert!(matches!(
        refused.outcome,
        Err(ResolveError::Refused(Refusal::NotFound))
    ));
    let down = prefix_plan(&req(Some(b"acme"), Some("down-x")));
    assert!(matches!(down.outcome, Err(ResolveError::Unavailable(_))));
    let (_, r) = ok("acme", Some("foreign-x"));
    assert_eq!(r.tenant.as_str(), "foreign");
    assert_eq!(
        r.grant.physical_namespace.unwrap().as_str(),
        "t_foreign__foreign-x"
    );
}

#[test]
fn a_noperm_tenant_gets_no_permissions() {
    let (_, r) = ok("noperm-acme", Some("orders"));
    assert_eq!(r.grant.permissions, Permissions::default());
    assert_eq!(
        ok("acme", Some("orders")).1.grant.permissions,
        Permissions::ALL
    );
}
