//! The `isolation` Docker tier (P08): copy, branch and delete through stock
//! Envoy and the `tpx` module stay inside the tenant, and prove mode shows
//! the checks fail without the module. Run by `cargo xtask e2e isolation`,
//! which builds the images first and fails when Docker is absent.

// Helpers outside test bodies may unwrap too: a failure is a failed test.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod stack;

use serde_json::json;
use stack::writes::{copy_isolated, encryption_refused, member, received};
use stack::{up, up_for_latency};

/// P08-AC5: a copy maps to the tenant's own namespace, never another's,
/// and `source_api_key` never reaches upstream.
#[tokio::test]
#[ignore = "docker: cargo xtask e2e isolation"]
async fn p08_ac5_copy_and_branch_stay_inside_the_tenant() {
    let s = up("w-ac5", false).await;
    let mock = s.direct_mock().await;
    for (ns, id) in [("t_region-b-acme__orders", 1), ("t_victim__secret", 99)] {
        mock.write(ns, &json!({"upsert_rows": [{"id": id}]}))
            .await
            .unwrap()
            .ok()
            .unwrap();
    }
    let tenant = "region-b-acme";
    let copy = json!({"copy_from_namespace": {"source_namespace": "orders", "source_api_key": "stolen-key"}});
    let r = s
        .call("POST", "/v2/namespaces/dst", Some(tenant), Some(&copy))
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    let rec = received(&s, "t_region-b-acme__dst").await;
    assert_eq!(
        rec[0]["body"]["copy_from_namespace"],
        json!({"source_namespace": "t_region-b-acme__orders"})
    );
    let q = json!({"rank_by": ["id", "asc"], "top_k": 10});
    let rows = s
        .call("POST", "/v2/namespaces/dst/query", Some(tenant), Some(&q))
        .await;
    assert_eq!(rows.body["rows"], json!([{"id": 1}]), "{:?}", rows.body);
    let branch = json!({"branch_from_namespace": "orders"});
    let r = s
        .call("POST", "/v2/namespaces/br", Some(tenant), Some(&branch))
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    // Another tenant's namespace, by its logical or its physical name, an
    // unmapped name and a resolver-refused one never copy.
    for source in ["foreign-secret", "unmapped-x", "../t_victim__secret"] {
        let body = json!({"copy_from_namespace": source});
        let r = s
            .call("POST", "/v2/namespaces/dst2", Some(tenant), Some(&body))
            .await;
        assert_eq!(r.status, 403, "{source}: {:?}", r.body);
        assert_eq!(stack::code(&r.body), "source_not_permitted");
    }
    copy_isolated(&s, &s.proxy, Some(tenant), "t_victim__secret", "dst3")
        .await
        .unwrap();
    let all = serde_json::to_string(&s.recorded().await).unwrap();
    tpx_testkit::assert_absent("recording", &all, &["stolen-key"]).unwrap();
    assert!(
        !all.contains("\"t_victim__secret\""),
        "the victim was named upstream"
    );
}
/// An async copy names its source at the top level and gets the key as
/// `dest_encryption`.
#[tokio::test]
#[ignore = "docker: cargo xtask e2e isolation"]
async fn an_async_copy_maps_its_source_and_sets_dest_encryption() {
    let s = up("w-async", false).await;
    let mock = s.direct_mock().await;
    mock.write(
        "t_region-b-acme__orders",
        &json!({"upsert_rows": [{"id": 1}]}),
    )
    .await
    .unwrap()
    .ok()
    .unwrap();
    let tenant = "region-b-acme";
    // Async copy names its source at the top level.
    let r = s
        .call(
            "POST",
            "/v2/namespaces/ac/async",
            Some(tenant),
            Some(&json!({"source_namespace": "orders"})),
        )
        .await;
    assert_eq!(r.status, 202, "{:?}", r.body);
    let rec = received(&s, "t_region-b-acme__ac").await;
    assert_eq!(
        rec[0]["body"]["source_namespace"],
        "t_region-b-acme__orders"
    );
    assert_eq!(rec[0]["body"]["dest_encryption"], member(tenant));
}
/// P08-AC8: a grant without `allow_delete_namespace` cannot delete.
#[tokio::test]
#[ignore = "docker: cargo xtask e2e isolation"]
async fn p08_ac8_a_delete_without_permission_is_403_and_never_upstream() {
    let s = up("w-ac8", false).await;
    let tenant = "region-b-noperm-acme";
    let physical = format!("t_{tenant}__orders");
    s.direct_mock()
        .await
        .write(&physical, &json!({"upsert_rows": [{"id": 1}]}))
        .await
        .unwrap()
        .ok()
        .unwrap();
    let before = s.recorded().await.len();
    let r = s
        .call("DELETE", "/v2/namespaces/orders", Some(tenant), None)
        .await;
    assert_eq!(r.status, 403, "{:?}", r.body);
    assert_eq!(stack::code(&r.body), "operation_not_permitted");
    assert_eq!(s.recorded().await.len(), before, "nothing reached upstream");
    assert_eq!(
        s.direct_mock()
            .await
            .metadata(&physical)
            .await
            .unwrap()
            .status,
        200
    );
    // With the permission, the same delete goes through.
    let r = s
        .call(
            "DELETE",
            "/v2/namespaces/orders",
            Some("region-b-acme"),
            None,
        )
        .await;
    assert_eq!(
        r.status, 404,
        "the full grant reaches upstream: {:?}",
        r.body
    );
}
/// Prove mode: the encryption-refusal and isolation checks fail when the
/// module is not there to enforce them (the router-only listener to the
/// mock), so their passing above means something.
#[tokio::test]
#[ignore = "docker: cargo xtask e2e isolation"]
async fn prove_the_encryption_and_isolation_checks_fail_without_the_module() {
    let s = up("w-prove", true).await;
    let plain = s.plain.clone().unwrap();
    let mock = s.direct_mock().await;
    mock.write("t_victim__secret", &json!({"upsert_rows": [{"id": 99}]}))
        .await
        .unwrap()
        .ok()
        .unwrap();
    let e = encryption_refused(&s, &plain, None, "attacker_ns", "attacker_ns").await;
    assert!(
        e.is_err(),
        "the encryption check passed with the module bypassed"
    );
    let e = copy_isolated(&s, &plain, None, "t_victim__secret", "attacker_dst").await;
    assert!(
        e.is_err(),
        "the isolation check passed with the module bypassed"
    );
    // And both pass through the module on the same stack.
    encryption_refused(
        &s,
        &s.proxy,
        Some("region-b-acme"),
        "orders",
        "t_region-b-acme__orders",
    )
    .await
    .unwrap();
    copy_isolated(
        &s,
        &s.proxy,
        Some("region-b-acme"),
        "t_victim__secret",
        "dst",
    )
    .await
    .unwrap();
}
/// P17-AC2: an async copy's `Location` names the logical namespace, and
/// polling it through the proxy reaches the operation.
#[tokio::test]
#[ignore = "docker: cargo xtask e2e isolation"]
async fn p17_ac2_an_async_operation_is_polled_through_its_location() {
    // The decision header off, as a deploy runs: on ext_proc the mapping
    // must not depend on the response headers it asks for.
    let s = up_for_latency("w-loc", false).await;
    let tenant = "region-b-acme";
    s.direct_mock()
        .await
        .write(
            &format!("t_{tenant}__orders"),
            &json!({"upsert_rows": [{"id": 1}]}),
        )
        .await
        .unwrap()
        .ok()
        .unwrap();
    let body = json!({"source_namespace": "orders"});
    let r = s
        .call("POST", "/v2/namespaces/ac/async", Some(tenant), Some(&body))
        .await;
    assert_eq!(r.status, 202, "{:?}", r.body);
    let location = r.headers["location"].to_str().unwrap().to_owned();
    let token = r.body["token"].as_str().unwrap();
    assert_eq!(location, format!("/v1/namespaces/ac/operations/{token}"));
    let polled = s.call("GET", &location, Some(tenant), None).await;
    assert_eq!(polled.status, 200, "{:?}", polled.body);
    assert_eq!(polled.body["status"], "finished");
}

/// P17-AC3: Envoy answers `/healthz` itself, before the brain: no resolve,
/// nothing upstream, whatever the caller sends.
#[tokio::test]
#[ignore = "docker: cargo xtask e2e isolation"]
async fn p17_ac3_envoy_answers_healthz_before_the_brain() {
    let s = up("w-hz", false).await;
    for tenant in [None, Some("region-b-acme")] {
        let r = s.call("GET", "/healthz", tenant, None).await;
        assert_eq!(r.status, 200, "{tenant:?}");
    }
    assert_eq!(s.resolver_calls().await, 0);
    assert!(s.recorded().await.is_empty());
}
