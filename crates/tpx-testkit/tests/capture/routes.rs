//! The capture tier's per-route check, beside `capture.rs`, which is at its
//! line budget.

use serde_json::{Value, json};
use tpx_core::Route;

use super::stack::capture::{TENANT, TOPIC, capturing, physical, scan, write};
use super::stack::writes::{member, received};

/// Every captured route publishes, not only writes and deletes: a schema
/// update, a metadata patch and an async copy each become one record with
/// their route and method, and the async copy's body is the one forwarded
/// (source mapped) less the injected destination key, which turbopuffer got
/// (P13-AC10, ADR 0032).
#[tokio::test]
#[ignore = "docker: cargo xtask e2e capture"]
async fn every_captured_route_publishes_its_record() {
    let (s, _slot) = capturing("cap-routes").await;
    assert_eq!(
        write(&s, "meta", &json!({"upsert_rows": [{"id": 1}]})).await,
        200
    );
    for (method, path, body, want) in [
        ("POST", "/v1/namespaces/meta/schema", json!({}), 200),
        ("PATCH", "/v1/namespaces/meta/metadata", json!({}), 200),
        (
            "POST",
            "/v2/namespaces/acopy/async",
            json!({"source_namespace": "meta"}),
            202,
        ),
    ] {
        let r = s.call(method, path, Some(TENANT), Some(&body)).await;
        assert_eq!(r.status, want, "{method} {path}: {:?}", r.body);
    }
    let meta = s.wait_records(TOPIC, &physical("meta"), 3).await;
    let routes: Vec<_> = meta
        .iter()
        .map(|r| {
            let m = r.decode().meta;
            (m.route, m.method)
        })
        .collect();
    assert_eq!(
        routes,
        [
            (Route::Write, "POST".to_owned()),
            (Route::UpdateSchema, "POST".to_owned()),
            (Route::PatchMetadata, "PATCH".to_owned()),
        ]
    );
    let copy = s.wait_records(TOPIC, &physical("acopy"), 1).await;
    let rec = copy[0].decode();
    assert_eq!(
        (rec.meta.route, rec.meta.method.as_str()),
        (Route::AsyncCopy, "POST")
    );
    let value: Value = serde_json::from_str(&copy[0].value).unwrap();
    assert_eq!(value["source_namespace"], physical("meta"));
    assert!(value.get("dest_encryption").is_none(), "{value}");
    let sent = received(&s, &physical("acopy")).await;
    assert_eq!(sent[0]["body"]["dest_encryption"], member(TENANT));
    scan(&copy).unwrap();
}

#[tokio::test]
#[ignore = "docker: cargo xtask e2e capture"]
async fn redpanda_starts_and_reports_ready() {
    let net = tpx_testkit::Network::create("redpanda").await.unwrap();
    let r = tpx_testkit::start(tpx_testkit::services::redpanda(), &net)
        .await
        .unwrap();
    assert!(
        r.internal_addr().ends_with("-redpanda:9092"),
        "{}",
        r.internal_addr()
    );
    let logs = r.logs().await.unwrap();
    assert!(!logs.is_empty());
}
