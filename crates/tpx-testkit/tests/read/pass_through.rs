//! Pass-through paths through real Envoy (P19, M12 of the review; ADR 0030).

use serde_json::json;
use tpx_testkit::assert_absent;

use crate::stack::{self, CLIENT_TOKEN, UPSTREAM_KEY, code};

/// P19-AC1: a request that matches an operator's rule reaches the grant's
/// region with its path unchanged and the tenant's key, and no client
/// credential and no `x-tpx-*` header it sent; a grant without the permission is 403,
/// and a path no rule matches is the proxy's 404, neither reaching
/// turbopuffer.
#[tokio::test]
#[ignore = "docker: cargo xtask e2e read"]
async fn p19_ac1_a_pass_through_path_reaches_turbopuffer_unchanged() {
    let tune = stack::Tuning {
        filter: Some(json!({"pass_through": [{"method": "POST", "path": "/v1/example/*"}]})),
        ..stack::Tuning::default()
    };
    let s = stack::up_configured(
        stack::Backend::from_env(),
        "p19pt",
        false,
        false,
        None,
        &tune,
    )
    .await;
    let forged = [("x-tpx-tenant", "forged-tenant")];
    let r = s
        .send_raw(
            &s.proxy,
            "/v1/example/a/b?n=1",
            Some("region-b-acme"),
            &forged,
            b"{}".to_vec(),
        )
        .await;
    // The mock knows no such route: its own 404, not the proxy's.
    assert_eq!(r.status, 404, "{:?}", r.body);
    assert_ne!(code(&r.body), "route_not_supported", "{:?}", r.body);
    let denied = s
        .send_raw(
            &s.proxy,
            "/v1/example/c",
            Some("region-b-noperm-acme"),
            &[],
            b"{}".to_vec(),
        )
        .await;
    assert_eq!(denied.status, 403, "{:?}", denied.body);
    let unmatched = s
        .send_raw(
            &s.proxy,
            "/v1/other",
            Some("region-b-acme"),
            &[],
            b"{}".to_vec(),
        )
        .await;
    assert_eq!(unmatched.status, 404);
    assert_eq!(code(&unmatched.body), "route_not_supported");

    let rec = s.recorded().await;
    let seen: Vec<_> = rec
        .iter()
        .filter(|r| r["path"].as_str().is_some_and(|p| p.starts_with("/v1/")))
        .collect();
    assert_eq!(
        seen.len(),
        1,
        "only the permitted, matched request: {seen:?}"
    );
    let got = seen[0];
    assert_eq!(got["path"], "/v1/example/a/b");
    assert_eq!(got["query"], "n=1");
    assert_eq!(got["method"], "POST");
    let headers = got["headers"].to_string();
    assert!(
        headers.contains(&format!("\"Bearer {UPSTREAM_KEY}\"")),
        "the tenant's key goes upstream: {headers}"
    );
    // The tenant header the brain sets, never the one the client forged.
    assert!(!headers.contains("forged"), "{headers}");
    let tenant: Vec<&str> = got["headers"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|h| h[0] == "x-tpx-tenant")
        .filter_map(|h| h[1].as_str())
        .collect();
    assert_eq!(tenant, ["region-b-acme"], "{headers}");
    assert_absent("upstream request", &headers, &[CLIENT_TOKEN]).unwrap();
}
