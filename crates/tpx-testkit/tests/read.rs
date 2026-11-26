//! The `read` Docker tier (P07): requests through stock Envoy and the `tpx`
//! module reach the tenant's physical namespace in the tenant's region with
//! the tenant's key. Run by `cargo xtask e2e read`, which builds the images
//! first and fails when Docker is absent.

// Helpers outside test bodies may unwrap too: a failure is a failed test.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[path = "read/access_log.rs"]
mod access_log;
mod stack;

use serde_json::{Value, json};
use stack::{CLIENT_TOKEN, UPSTREAM_KEY, code, up};
use tpx_testkit::assert_absent;

fn header<'a>(rec: &'a Value, name: &str) -> Option<&'a str> {
    rec["headers"]
        .as_array()?
        .iter()
        .find(|h| h[0] == name)
        .and_then(|h| h[1].as_str())
}

fn decision(r: &stack::Got) -> Option<&str> {
    r.headers
        .get("x-tpx-decision")
        .and_then(|v| v.to_str().ok())
}

#[tokio::test]
#[ignore = "docker: cargo xtask e2e read"]
async fn p07_ac1_a_query_reaches_the_physical_namespace_and_returns_its_rows() {
    let s = up("ac1", false).await;
    let mf = s.direct_minifugu().await;
    mf.write(
        "t_acme__orders",
        &json!({"upsert_rows": [{"id": 1, "t": "acme"}]}),
    )
    .await
    .unwrap()
    .ok()
    .unwrap();
    // The unrewritten name holds other rows, so a missed rewrite shows.
    mf.write("orders", &json!({"upsert_rows": [{"id": 9, "t": "raw"}]}))
        .await
        .unwrap()
        .ok()
        .unwrap();
    let q = json!({"rank_by": ["id", "asc"], "top_k": 10, "include_attributes": ["t"]});
    let r = s
        .call(
            "POST",
            "/v2/namespaces/orders/query",
            Some("acme"),
            Some(&q),
        )
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    assert_eq!(r.body["rows"], json!([{"id": 1, "t": "acme"}]));
    assert_eq!(decision(&r), Some("route=query; cache=miss; region=local"));
    // The second is a hit, decided on the worker.
    let r = s
        .call(
            "POST",
            "/v2/namespaces/orders/query",
            Some("acme"),
            Some(&q),
        )
        .await;
    assert_eq!(r.status, 200);
    assert_eq!(decision(&r), Some("route=query; cache=hit; region=local"));
    assert_eq!(s.resolver_calls().await, 1);
}

#[tokio::test]
#[ignore = "docker: cargo xtask e2e read"]
async fn p07_ac2_upstream_sees_the_tenant_key_and_never_the_client_token() {
    let s = up("ac2", false).await;
    let q = json!({"rank_by": ["id", "asc"], "top_k": 1});
    s.call(
        "POST",
        "/v2/namespaces/orders/query",
        Some("region-b-acme"),
        Some(&q),
    )
    .await;
    let rec = s.recorded().await;
    assert_eq!(rec.len(), 1, "{rec:?}");
    assert_eq!(
        rec[0]["path"],
        "/v2/namespaces/t_region-b-acme__orders/query"
    );
    assert_eq!(
        header(&rec[0], "authorization"),
        Some(&format!("Bearer {UPSTREAM_KEY}")[..])
    );
    assert_eq!(header(&rec[0], "x-tpx-tenant"), Some("region-b-acme"));
    // The ext_proc backend hands the key over in this header; Envoy must
    // remove it before the router (ADR 0026).
    assert_eq!(header(&rec[0], "x-tpx-credential"), None);
    assert_eq!(
        header(&rec[0], "x-tpx-physical-ns"),
        Some("t_region-b-acme__orders")
    );
    let recording = serde_json::to_string(&rec).unwrap();
    assert_absent("recording", &recording, &[CLIENT_TOKEN]).unwrap();
    // Positive control: the same scan finds the key the mock holds by design.
    assert!(assert_absent("recording", &recording, &[UPSTREAM_KEY]).is_err());
    assert_eq!(
        recording.matches(UPSTREAM_KEY).count(),
        1,
        "the key reaches upstream once, in `authorization`"
    );
    let logs = s.brain_logs().await;
    assert_absent("envoy log", &logs, &[UPSTREAM_KEY, CLIENT_TOKEN]).unwrap();
    let rlogs = s.resolver.logs().await.unwrap();
    assert_absent("resolver log", &rlogs, &[UPSTREAM_KEY, CLIENT_TOKEN]).unwrap();
}

#[tokio::test]
#[ignore = "docker: cargo xtask e2e read"]
async fn p07_ac3_tenants_are_isolated_on_query_and_list() {
    let s = up("ac3", false).await;
    let mf = s.direct_minifugu().await;
    for (ns, id) in [
        ("t_acme__orders", 1),
        ("t_globex__orders", 2),
        ("t_globex__other", 3),
    ] {
        mf.write(ns, &json!({"upsert_rows": [{"id": id}]}))
            .await
            .unwrap()
            .ok()
            .unwrap();
    }
    let q = json!({"rank_by": ["id", "asc"], "top_k": 10});
    let r = s
        .call(
            "POST",
            "/v2/namespaces/orders/query",
            Some("globex"),
            Some(&q),
        )
        .await;
    assert_eq!(r.body["rows"], json!([{"id": 2}]), "{:?}", r.body);
    let list = s.call("GET", "/v1/namespaces", Some("globex"), None).await;
    assert_eq!(list.status, 200, "{:?}", list.body);
    let ids: Vec<&str> = list.body["namespaces"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["orders", "other"], "{:?}", list.body);
    let acme = s
        .call("GET", "/v1/namespaces?prefix=", Some("acme"), None)
        .await;
    assert_eq!(
        acme.body["namespaces"],
        json!([{"id": "orders"}]),
        "{:?}",
        acme.body
    );
}

#[tokio::test]
#[ignore = "docker: cargo xtask e2e read"]
async fn p07_ac4_an_unknown_route_is_404_and_never_reaches_upstream() {
    let s = up("ac4", false).await;
    for (m, p) in [
        ("GET", "/v2/namespaces/orders/export"),
        ("PUT", "/v2/namespaces/orders/query"),
        // `POST /v2/namespaces/{ns}` is the write route since P08.
        ("PATCH", "/v2/namespaces/orders"),
    ] {
        let r = s.call(m, p, Some("region-b-acme"), None).await;
        assert_eq!(r.status, 404, "{m} {p}");
        assert_eq!(code(&r.body), "route_not_supported");
    }
    assert!(s.recorded().await.is_empty());
    assert_eq!(s.resolver_calls().await, 0);
}

#[tokio::test]
#[ignore = "docker: cargo xtask e2e read"]
async fn p07_ac5_refused_is_403_and_an_unavailable_resolver_is_503() {
    let s = up("ac5", false).await;
    let r = s
        .call("GET", "/v1/namespaces/o/metadata", Some("refuse-x"), None)
        .await;
    assert_eq!((r.status, code(&r.body)), (403, "tenant_refused"));
    let r = s
        .call("GET", "/v1/namespaces/o/metadata", Some("boom-x"), None)
        .await;
    assert_eq!((r.status, code(&r.body)), (503, "resolver_unavailable"));
    // P18-AC3: through Envoy, on either backend.
    assert_eq!(r.headers["retry-after"], "1");
    assert!(s.recorded().await.is_empty());
}

#[tokio::test]
#[ignore = "docker: cargo xtask e2e read"]
async fn p07_ac7_region_b_reaches_cluster_b_and_local_does_not() {
    let s = up("ac7", false).await;
    let q = json!({"rank_by": ["id", "asc"], "top_k": 1});
    s.call(
        "POST",
        "/v2/namespaces/o/query",
        Some("region-b-x"),
        Some(&q),
    )
    .await;
    s.call("POST", "/v2/namespaces/o/query", Some("acme"), Some(&q))
        .await;
    let rec = s.recorded().await;
    let paths: Vec<_> = rec.iter().map(|r| r["path"].as_str().unwrap()).collect();
    assert_eq!(paths, ["/v2/namespaces/t_region-b-x__o/query"]);
    let r = s
        .call(
            "POST",
            "/v2/namespaces/o/query",
            Some("region-nowhere-x"),
            Some(&q),
        )
        .await;
    assert_eq!((r.status, code(&r.body)), (502, "invalid_grant"));
}

/// Every header-only route: method, logical path, body.
fn header_only_routes() -> Vec<(&'static str, &'static str, Option<Value>)> {
    let rank = || Some(json!({"rank_by": ["id", "asc"]}));
    vec![
        ("POST", "/v2/namespaces/orders/query", rank()),
        ("POST", "/v2/namespaces/orders/explain_query", rank()),
        ("GET", "/v1/namespaces/orders/schema", None),
        ("POST", "/v1/namespaces/orders/schema", Some(json!({}))),
        ("GET", "/v1/namespaces/orders/metadata", None),
        ("GET", "/v2/namespaces/orders/metadata", None),
        ("PATCH", "/v1/namespaces/orders/metadata", Some(json!({}))),
        ("GET", "/v1/namespaces/orders/hint_cache_warm", None),
        (
            "POST",
            "/v1/namespaces/orders/_debug/recall",
            Some(json!({})),
        ),
        ("GET", "/v1/namespaces/orders/operations/op-1", None),
        ("DELETE", "/v2/namespaces/orders", None),
    ]
}

/// Every header-only route reaches the mock at the physical name; metadata
/// comes back under the logical one.
#[tokio::test]
#[ignore = "docker: cargo xtask e2e read"]
async fn every_header_only_route_reaches_its_physical_namespace() {
    let s = up("routes", false).await;
    let t = "region-b-acme";
    let phys = "t_region-b-acme__orders";
    s.direct_mock()
        .await
        .write(phys, &json!({"upsert_rows": [{"id": 1}]}))
        .await
        .unwrap();
    let routes = header_only_routes();
    let before = s.recorded().await.len();
    for (m, p, body) in &routes {
        let r = s.call(m, p, Some(t), body.as_ref()).await;
        assert_ne!(code(&r.body), "route_not_supported", "{m} {p}");
        if p.ends_with("/metadata") && *m == "GET" && r.status == 200 {
            let text = r.body.to_string();
            assert!(!text.contains(phys), "{m} {p}: {text}");
        }
    }
    let rec = s.recorded().await;
    let got: Vec<String> = rec[before..]
        .iter()
        .map(|r| {
            let (m, p) = (r["method"].as_str(), r["path"].as_str());
            format!("{} {}", m.unwrap(), p.unwrap())
        })
        .collect();
    let want: Vec<String> = routes
        .iter()
        .map(|(m, p, _)| format!("{m} {}", p.replace("/orders", &format!("/{phys}"))))
        .collect();
    assert_eq!(got, want);
}

/// The module's counters reach Envoy's Prometheus endpoint with bounded
/// labels, and the decision header names the region, never the tenant.
#[tokio::test]
#[ignore = "docker: cargo xtask e2e read"]
async fn module_metrics_reach_prometheus_with_bounded_labels() {
    let s = up("metrics", false).await;
    let q = json!({"rank_by": ["id", "asc"]});
    let path = "/v2/namespaces/orders/query";
    for _ in 0..2 {
        s.call("POST", path, Some("region-b-acme"), Some(&q)).await;
    }
    let r = s.call("POST", path, Some("region-b-acme"), Some(&q)).await;
    let said = decision(&r).unwrap();
    assert_eq!(said, "route=query; cache=hit; region=b");
    assert!(!said.contains("acme") && !said.contains("orders"), "{said}");
    assert_eq!(
        s.call("POST", path, Some("refuse-x"), Some(&q))
            .await
            .status,
        403
    );
    s.call("GET", "/v1/nope", Some("acme"), None).await;
    // Cache gauges export at most once a second, when a stream completes.
    tokio::time::sleep(std::time::Duration::from_millis(1_100)).await;
    s.call("POST", path, Some("region-b-acme"), Some(&q)).await;
    // Histograms reach the admin endpoint at Envoy's stats flush (5 s by
    // default), so wait for the resolver latency to land.
    let mut text = s.prometheus().await;
    for _ in 0..80 {
        if !text.contains("tpx_resolver_latency_us_count{} 0") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        text = s.prometheus().await;
    }
    // The value of the first sample whose line holds every `*`-separated part.
    let value = |needle: &str| {
        text.lines()
            .filter(|l| !l.starts_with('#') && needle.split('*').all(|p| l.contains(p)))
            .find_map(|l| l.rsplit(' ').next()?.parse::<f64>().ok())
    };
    for needle in [
        "tpx_requests_total*route=\"query\"*outcome=\"hit\"",
        "tpx_requests_total*route=\"query\"*outcome=\"miss\"",
        "tpx_local_replies_total*code=\"tenant_refused\"",
        "tpx_local_replies_total*code=\"route_not_supported\"",
        "tpx_resolver_latency_us_count",
        "tpx_cache_hits",
    ] {
        // Envoy lists defined metrics even unset, so the value must move.
        let got = value(needle);
        assert!(
            got.is_some_and(|n| n >= 1.0),
            "{needle} = {got:?} in:\n{text}"
        );
    }
    assert!(
        !text.contains("acme") && !text.contains("refuse-x"),
        "{text}"
    );
}

/// Prove mode for the log scan (P12-AC4): with Envoy logging each
/// request's headers at debug level, as a careless deploy might, the scan
/// of its log finds the client token, so a clean scan in AC2 means
/// something.
#[tokio::test]
#[ignore = "docker: cargo xtask e2e read"]
async fn prove_the_log_scan_finds_a_logged_credential() {
    let s = stack::prove::up_logging_headers("logprove").await;
    let r = s
        .call(
            "POST",
            "/v2/namespaces/orders/query",
            Some("region-b-acme"),
            Some(&json!({"rank_by": ["id", "asc"], "top_k": 1})),
        )
        .await;
    assert_eq!(r.status, 404, "routed to the mock, which has no rows");
    let logs = s.brain_logs().await;
    assert!(
        assert_absent("envoy log", &logs, &[CLIENT_TOKEN]).is_err(),
        "the scan missed a token Envoy logged"
    );
}

/// P17-AC1: a pushed invalidation drops the cached grant at once.
#[tokio::test]
#[ignore = "docker: cargo xtask e2e read"]
async fn p17_ac1_a_pushed_invalidation_drops_the_cached_grant() {
    let s = up("p17ac1", false).await;
    // A whole-tenant invalidation drops the tenant's List grant too.
    let path = "/v1/namespaces";
    for _ in 0..2 {
        assert_eq!(s.call("GET", path, Some("acme"), None).await.status, 200);
    }
    assert_eq!(s.resolver_calls().await, 1, "the second was a hit");
    s.invalidate("acme", "").await;
    let mut missed = false;
    for _ in 0..50 {
        let r = s.call("GET", path, Some("acme"), None).await;
        assert_eq!(r.status, 200);
        if decision(&r).is_some_and(|d| d.contains("cache=miss")) {
            missed = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(missed, "the invalidation never dropped the grant");
    assert_eq!(s.resolver_calls().await, 2);
}
