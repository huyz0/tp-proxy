//! Credential handling (P07.3).

use tpx_core::{Credential, Permissions, SecretString};

use super::CREDENTIAL_STATE;
use super::tests::{UPSTREAM_KEY, fixed, query, replied, rig, rig_with, send, settings};
use crate::Metric;
use crate::fake::FakeActions;

fn state_is(a: &FakeActions, want: &str) -> bool {
    a.filter_state.get(CREDENTIAL_STATE).map(Vec::as_slice) == Some(want.as_bytes())
}

#[tokio::test]
async fn the_client_credential_goes_and_the_tenant_key_rides_in_filter_state() {
    let rig = rig();
    let mut a = FakeActions::request(
        "POST",
        "/v2/namespaces/orders/query",
        &[
            ("x-tenant", "acme"),
            ("authorization", "Bearer client-token"),
            ("x-api-key", "client-key"),
        ],
    );
    send(&rig, &mut a).await;
    assert_eq!(a.header("authorization"), None);
    assert_eq!(a.header("x-api-key"), None);
    assert!(state_is(&a, UPSTREAM_KEY), "{a:?}");
    // The key is in no request header.
    assert!(a.request.iter().all(|(_, v)| {
        !v.windows(UPSTREAM_KEY.len())
            .any(|w| w == UPSTREAM_KEY.as_bytes())
    }));
}

#[tokio::test]
async fn an_api_key_grant_is_used_as_is() {
    let rig = rig_with(
        fixed(
            Permissions::ALL,
            true,
            Credential::ApiKey(SecretString::from("inline-key".to_owned())),
        ),
        settings(),
    );
    let mut a = query("acme");
    send(&rig, &mut a).await;
    assert!(state_is(&a, "inline-key"));
}

#[tokio::test]
async fn a_secret_ref_the_config_lacks_or_an_empty_key_is_502() {
    for upstream in [
        Credential::SecretRef("unknown".into()),
        Credential::ApiKey(SecretString::from(String::new())),
    ] {
        let rig = rig_with(fixed(Permissions::ALL, true, upstream), settings());
        let mut a = FakeActions::request(
            "POST",
            "/v2/namespaces/orders/query",
            &[
                ("x-tenant", "acme"),
                ("authorization", "Bearer client-token"),
            ],
        );
        send(&rig, &mut a).await;
        assert_eq!(replied(&a), Some(502));
        assert!(a.local_reply.unwrap().body.contains("invalid_grant"));
        assert!(a.filter_state.is_empty());
        // P18-AC6: told apart from the resolver's own bad grant.
        assert!(a.metrics.contains(&Metric::GrantError("no_credential")));
        assert!(a.metrics.contains(&Metric::ResolverOutcome("ok")));
    }
}

/// P18-AC6: a refused resolve counts its gRPC code.
#[tokio::test]
async fn p18_ac6_a_refused_resolve_counts_its_code() {
    let rig = rig();
    let mut a = query("refuse-x");
    send(&rig, &mut a).await;
    assert_eq!(replied(&a), Some(403));
    assert!(
        a.metrics
            .contains(&Metric::ResolverOutcome("permission_denied")),
        "{:?}",
        a.metrics
    );
}

/// P18-AC6: a grant that gives no list prefix cannot serve a namespace
/// list, and is counted as unroutable.
#[tokio::test]
async fn p18_ac6_a_grant_without_a_list_prefix_counts_unroutable() {
    let rig = rig_with(
        fixed(Permissions::ALL, false, Credential::SecretRef("k".into())),
        settings(),
    );
    let mut a = FakeActions::request("GET", "/v1/namespaces", &[("x-tenant", "acme")]);
    send(&rig, &mut a).await;
    assert_eq!(replied(&a), Some(502));
    assert!(
        a.metrics.contains(&Metric::GrantError("unroutable")),
        "{:?}",
        a.metrics
    );
}
