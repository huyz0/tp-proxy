//! `cargo xtask smoke --real` (P12.7): the module, unchanged from the user
//! guide's config, in front of a real turbopuffer. Manual and not gated:
//! the development setup has no turbopuffer account, so every gate runs
//! against the mock, and this is how a deployment checks the mock was
//! right.
//!
//! It reads `TPUF_API_KEY` (a key for a throwaway organisation: the suite
//! writes and deletes a namespace) and `TPUF_REGION` (`aws-us-east-1`, the
//! default, or `gcp-us-central1`). The mock resolver grants a tenant whose
//! `secret_ref` names the mounted key and no CMEK key, since a real
//! turbopuffer would refuse an invented one.

// Helpers outside test bodies may unwrap too: a failure is a failed test.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod stack;

use std::path::Path;

use serde_json::{Value, json};
use stack::CLIENT_TOKEN;
use tpx_testkit::services::{mock_resolver, module_envoy};
use tpx_testkit::{Network, Running, start};

const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
const KEY_FILE: &str = "/etc/tpx/keys/tpuf-prod";

/// The guide's config for `region`.
fn config(region: &str) -> &'static str {
    match region {
        "aws-us-east-1" => "deploy/envoy/module-one-region.yaml",
        "gcp-us-central1" => "deploy/envoy/module.yaml",
        other => panic!("TPUF_REGION={other}: expected aws-us-east-1 or gcp-us-central1"),
    }
}

async fn call(
    envoy: &Running,
    tenant: &str,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> (u16, Value) {
    let base = envoy.url().await.unwrap();
    let m = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
    let mut r = reqwest::Client::new()
        .request(m, format!("{base}{path}"))
        .bearer_auth(CLIENT_TOKEN)
        .header("x-tenant", tenant);
    if let Some(b) = body {
        r = r.json(&b);
    }
    let r = r.send().await.unwrap();
    let status = r.status().as_u16();
    let text = r.text().await.unwrap();
    (
        status,
        serde_json::from_str(&text).unwrap_or(Value::String(text)),
    )
}

/// Write, query, list and delete one namespace through the proxy.
#[tokio::test]
#[ignore = "real turbopuffer: cargo xtask smoke --real"]
async fn smoke_against_a_real_turbopuffer() {
    let key =
        std::env::var("TPUF_API_KEY").expect("TPUF_API_KEY: a key for a throwaway organisation");
    let region = std::env::var("TPUF_REGION").unwrap_or_else(|_| "aws-us-east-1".into());
    let yaml = std::fs::read_to_string(Path::new(ROOT).join(config(&region))).unwrap();
    let net = Network::create("smoke").await.unwrap();
    let _resolver = start(mock_resolver(), &net).await.unwrap();
    let envoy = module_envoy(&yaml, 10000, stack::IMAGE).with_file(KEY_FILE, key.trim().as_bytes());
    let envoy = start(envoy, &net).await.unwrap();
    // A fixed tenant, so a namespace an earlier failed run left behind is
    // the one cleared here first, best effort.
    let tenant = format!("ref-tpuf-prod--region-{region}--nokms-smoke");
    let _ = call(&envoy, &tenant, "DELETE", "/v2/namespaces/smoke", None).await;

    let (s, b) = call(
        &envoy,
        &tenant,
        "POST",
        "/v2/namespaces/smoke",
        Some(json!({"upsert_rows": [{"id": 1, "vector": [0.1, 0.2]}], "distance_metric": "cosine_distance"})),
    )
    .await;
    assert_eq!(s, 200, "write: {b}");
    let (s, b) = call(
        &envoy,
        &tenant,
        "POST",
        "/v2/namespaces/smoke/query",
        Some(json!({"rank_by": ["id", "asc"], "top_k": 10})),
    )
    .await;
    assert_eq!(s, 200, "query: {b}");
    assert!(b.to_string().contains("\"id\":1"), "query: {b}");
    let (s, b) = call(&envoy, &tenant, "GET", "/v1/namespaces", None).await;
    assert_eq!(s, 200, "list: {b}");
    let ids: Vec<&str> = b["namespaces"]
        .as_array()
        .map(|a| a.iter().filter_map(|n| n["id"].as_str()).collect())
        .unwrap_or_default();
    assert_eq!(
        ids,
        ["smoke"],
        "only the tenant's namespace, by its logical name: {b}"
    );
    let (s, b) = call(&envoy, &tenant, "DELETE", "/v2/namespaces/smoke", None).await;
    assert_eq!(s, 200, "delete: {b}");
}
