//! Operator `pass_through` rules (ADR 0030).

use std::sync::Mutex;

use tpx_core::{
    Credential, ErrorCode, Permissions, ResolveError, ResolveRequest, Resolved, Resolver,
};

use crate::actions::{CacheResult, HeadersStatus, Metric, Outcome};
use crate::fake::FakeActions;
use crate::filter::tests::{
    FixedResolver, UPSTREAM_KEY, fixed, query, replied, rig_with, send, settings,
};
use crate::filter::{
    CLUSTER_HEADER, CREDENTIAL_STATE, LOGICAL_HEADER, PHYSICAL_HEADER, TENANT_HEADER,
};
use crate::{FilterConfig, Settings};
use tpx_core::Route;

/// The test settings with `rules` as the config's `pass_through`.
fn with_rules(rules: &str) -> Settings {
    let c = FilterConfig::parse(format!(r#"{{"pass_through":{rules}}}"#).as_bytes()).unwrap();
    let mut s = settings();
    s.pass_through = c.settings(std::collections::HashMap::new()).pass_through;
    s
}

/// Records what it was asked, answers like [`FixedResolver`].
struct Recording(FixedResolver, Mutex<Vec<(Route, bool)>>);

impl Resolver for Recording {
    async fn resolve(&self, req: ResolveRequest) -> Result<Resolved, ResolveError> {
        self.1
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push((req.route, req.logical_namespace.is_some()));
        self.0.resolve(req).await
    }
}

fn recording(permissions: Permissions) -> Recording {
    Recording(
        fixed(
            permissions,
            true,
            Credential::SecretRef("tpuf-local".into()),
        ),
        Mutex::default(),
    )
}

fn billing(headers: &[(&str, &str)]) -> FakeActions {
    let mut h = vec![("x-tenant", "acme")];
    h.extend_from_slice(headers);
    FakeActions::request("GET", "/v1/billing?month=11", &h)
}

#[tokio::test]
async fn a_matched_path_is_forwarded_unchanged_with_the_tenant_key() {
    let rig = rig_with(
        recording(Permissions::ALL),
        with_rules(r#"[{"method":"GET","path":"/v1/billing"}]"#),
    );
    let mut a = billing(&[
        ("authorization", "Bearer client-token"),
        ("x-api-key", "client-key"),
        ("x-tpx-cluster", "forged"),
        ("x-tpx-route", "write"),
    ]);
    send(&rig, &mut a).await;
    assert_eq!(replied(&a), None);
    assert_eq!(a.header(":path"), Some("/v1/billing?month=11"));
    assert_eq!(a.header("authorization"), None);
    assert_eq!(a.header("x-api-key"), None);
    assert_eq!(
        a.header(CLUSTER_HEADER),
        Some("b"),
        "the grant's region, not the client's"
    );
    assert_eq!(a.header("x-tpx-route"), None, "never mirrored to capture");
    assert_eq!(a.header(TENANT_HEADER), Some("acme"));
    assert_eq!(a.header(LOGICAL_HEADER), None);
    assert_eq!(a.header(PHYSICAL_HEADER), None);
    assert_eq!(
        a.filter_state.get(CREDENTIAL_STATE).map(Vec::as_slice),
        Some(UPSTREAM_KEY.as_bytes())
    );
    assert_eq!(a.route_cache_clears, 1);
    assert_eq!(
        a.metrics.last(),
        Some(&Metric::Request {
            route: Some(Route::PassThrough),
            outcome: Outcome::Routed(CacheResult::Miss)
        })
    );
    let asked = rig.resolver.1.lock().unwrap().clone();
    assert_eq!(
        asked,
        [(Route::PassThrough, false)],
        "resolved with no namespace"
    );
}

#[tokio::test]
async fn a_tenant_without_the_permission_is_403() {
    let rig = rig_with(
        recording(Permissions {
            allow_pass_through: false,
            ..Permissions::ALL
        }),
        with_rules(r#"[{"method":"GET","path":"/v1/billing"}]"#),
    );
    let mut a = billing(&[]);
    send(&rig, &mut a).await;
    assert_eq!(replied(&a), Some(403));
    assert!(
        a.local_reply
            .unwrap()
            .body
            .contains("operation_not_permitted")
    );
    assert!(a.filter_state.is_empty());
}

#[tokio::test]
async fn an_unmatched_path_is_still_404_without_a_resolve() {
    let rig = rig_with(
        recording(Permissions::ALL),
        with_rules(r#"[{"method":"GET","path":"/v1/billing"},{"method":"GET","path":"/*"}]"#),
    );
    for (method, path) in [
        ("POST", "/v1/billing"),
        // Namespace paths outside the table never pass, even under `/*`.
        ("GET", "/v1/namespaces/orders"),
        ("HEAD", "/v1/namespaces/orders"),
        ("GET", "/v2/namespaces/orders/nope"),
        ("GET", "/v1/../v1/namespaces/orders"),
        ("GET", "/v1/%62illing"),
    ] {
        let mut a = FakeActions::request(method, path, &[("x-tenant", "acme")]);
        let mut f = rig.brain.filter();
        assert_eq!(f.on_request_headers(&mut a, false), HeadersStatus::Stop);
        assert_eq!(replied(&a), Some(404), "{method} {path}");
        assert_eq!(
            a.metrics,
            [Metric::Request {
                route: None,
                outcome: Outcome::Replied(ErrorCode::RouteNotSupported)
            }]
        );
    }
    assert!(rig.resolver.1.lock().unwrap().is_empty());
}

#[tokio::test]
async fn table_routes_are_untouched_by_a_catch_all() {
    let rig = rig_with(
        recording(Permissions::ALL),
        with_rules(r#"[{"method":"POST","path":"/*"}]"#),
    );
    let mut a = query("acme");
    send(&rig, &mut a).await;
    assert_eq!(
        a.header(":path"),
        Some("/v2/namespaces/t_acme__orders/query")
    );
    assert_eq!(rig.resolver.1.lock().unwrap()[0], (Route::Query, true));
}

#[tokio::test]
async fn the_default_config_refuses_every_pass_through_path() {
    let rig = rig_with(recording(Permissions::ALL), settings());
    let mut a = billing(&[]);
    send(&rig, &mut a).await;
    assert_eq!(replied(&a), Some(404));
}

#[tokio::test]
async fn the_decision_header_names_the_route() {
    let mut s = with_rules(r#"[{"method":"GET","path":"/v1/billing"}]"#);
    s.decision_header = true;
    let rig = rig_with(recording(Permissions::ALL), s);
    let mut a = billing(&[]);
    let mut f = send(&rig, &mut a).await;
    a.respond(200, &[], b"{}");
    f.on_response_headers(&mut a, false);
    let d = a
        .response_header_str("x-tpx-decision")
        .unwrap_or_default()
        .to_owned();
    assert!(d.contains("pass_through"), "{d}");
}

#[tokio::test]
async fn a_body_and_its_response_pass_unread() {
    let rig = rig_with(
        recording(Permissions::ALL),
        with_rules(r#"[{"method":"POST","path":"/v1/example/*"}]"#),
    );
    let mut a = FakeActions::request(
        "POST",
        "/v1/example/run",
        &[
            ("x-tenant", "acme"),
            ("content-length", "27"),
            ("accept-encoding", "gzip"),
        ],
    );
    let mut f = send(&rig, &mut a).await;
    assert_eq!(replied(&a), None);
    assert_eq!(a.header("content-length"), Some("27"), "not scanned");
    assert_eq!(a.header("accept-encoding"), Some("gzip"), "not mapped");
    let body: &[u8] = br#"{"encryption":{"mode":"x"}}"#;
    assert_eq!(a.body(&mut f, &[body], true), crate::BodyStatus::Continue);
    assert_eq!(a.forwarded, body, "forwarded byte for byte");
    assert_eq!(a.replaced, 0);
    a.respond(
        200,
        &[("content-type", "application/json")],
        br#"{"namespaces":[{"id":"t_x__y"}]}"#,
    );
    assert_eq!(
        f.on_response_headers(&mut a, false),
        HeadersStatus::Continue
    );
}

#[tokio::test]
async fn a_cached_list_grant_does_not_serve_pass_through() {
    // List and pass-through are route classes apart (ADR 0034): the
    // resolver is asked again, and its permission decides.
    for (allow, want) in [(true, None), (false, Some(403))] {
        let rig = rig_with(
            recording(Permissions {
                allow_pass_through: allow,
                ..Permissions::ALL
            }),
            with_rules(r#"[{"method":"GET","path":"/v1/billing"}]"#),
        );
        let mut list = FakeActions::request("GET", "/v1/namespaces", &[("x-tenant", "acme")]);
        send(&rig, &mut list).await;
        assert_eq!(replied(&list), None);
        let mut a = billing(&[]);
        let mut f = rig.brain.filter();
        assert_eq!(f.on_request_headers(&mut a, false), HeadersStatus::Stop);
        assert!(f.is_resolving(), "a miss, not the list's grant");
        let mut a = billing(&[]);
        send(&rig, &mut a).await;
        assert_eq!(replied(&a), want, "allow {allow}");
        if allow {
            assert_eq!(a.header(":path"), Some("/v1/billing?month=11"));
        }
        assert_eq!(
            rig.resolver.1.lock().unwrap().len(),
            2,
            "one resolve for the list, one for pass-through"
        );
    }
}
