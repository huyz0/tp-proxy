use super::*;
use axum::http::Request;
use http_body_util::BodyExt;
use std::time::{Duration, UNIX_EPOCH};
use tower::ServiceExt;

const CTX: &str = "encryption_context";

fn app_with(config: Config) -> (Arc<Mock>, Router) {
    let mock = Arc::new(
        Mock::new(config)
            .unwrap()
            .with_clock(|| UNIX_EPOCH)
            .with_tokio_timer(),
    );
    (mock.clone(), mock.router())
}

fn app() -> (Arc<Mock>, Router) {
    app_with(Config::default())
}

async fn send(app: &Router, method: &str, uri: &str, body: Option<&str>) -> Response {
    let req = Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", "Bearer upstream")
        .body(axum::body::Body::from(body.unwrap_or_default().to_owned()))
        .unwrap();
    app.clone().oneshot(req).await.unwrap()
}

async fn call(app: &Router, method: &str, uri: &str, body: Option<Value>) -> (u16, Value) {
    let text = body.map(|b| b.to_string());
    let r = send(app, method, uri, text.as_deref()).await;
    let status = r.status().as_u16();
    let bytes = r.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

fn cmek(key: &str, ctx: &str) -> Value {
    json!({"mode": "customer-managed", "key_name": key, CTX: {"tenant": ctx}})
}

/// P02-AC1: the mock is lenient about unknown top-level write fields.
#[tokio::test]
async fn p02_ac1_unknown_top_level_write_field_succeeds() {
    let (_, app) = app();
    let body = json!({"upsert_rows": [{"id": 1}], "future_field": {"x": 1}});
    let (status, r) = call(&app, "POST", "/v2/namespaces/a", Some(body)).await;
    assert_eq!((status, r["status"].clone()), (200, json!("OK")));
}

#[tokio::test]
async fn p02_ac2_spec_violation_is_400_and_recorded() {
    let (mock, app) = app();
    let bad = json!({"upsert_rows": [{"id": 1}], "deletes": "not-an-array"});
    let (status, r) = call(&app, "POST", "/v2/namespaces/a", Some(bad)).await;
    assert_eq!(status, 400);
    assert!(
        r["error"].as_str().unwrap().starts_with("spec_violation"),
        "{r}"
    );
    let rec = mock.recorded();
    assert_eq!(rec.len(), 1);
    assert!(rec[0].violation.as_deref().unwrap().contains("/deletes"));
    let (_, all) = call(&app, "GET", "/_mock/requests", None).await;
    assert_eq!(all["requests"][0]["status"], 400);
    assert!(all["requests"][0]["violation"].is_string());
    let (status, _) = call(&app, "GET", "/v1/namespaces?page_size=0", None).await;
    assert_eq!(status, 400);
    let (status, _) = call(&app, "GET", "/v1/namespaces?page_size=x%ZZ", None).await;
    assert_eq!(status, 400);
    let r = send(&app, "POST", "/v2/namespaces/a/query", Some("{not json")).await;
    assert_eq!(r.status(), 400);
    assert!(mock.recorded().iter().all(|r| r.violation.is_some()));
}

#[tokio::test]
async fn p02_ac3_a_changed_key_or_context_is_refused_and_metadata_keeps_the_first() {
    let (_, app) = app();
    let first = json!({"upsert_rows": [{"id": 1}], "encryption": cmek("K", "C")});
    assert_eq!(
        call(&app, "POST", "/v2/namespaces/a", Some(first)).await.0,
        200
    );
    for enc in [cmek("K2", "C"), cmek("K", "C2")] {
        let w = json!({"upsert_rows": [{"id": 2}], "encryption": enc});
        assert_eq!(call(&app, "POST", "/v2/namespaces/a", Some(w)).await.0, 400);
    }
    let (status, m) = call(&app, "GET", "/v2/namespaces/a/metadata", None).await;
    assert_eq!(status, 200);
    assert_eq!(m["encryption"], cmek("K", "C"));
    assert_eq!(m["approx_row_count"], 1);
}

#[tokio::test]
async fn the_context_field_follows_the_config() {
    let config = Config {
        context_field: "ctx".into(),
        ..Config::default()
    };
    let (_, app) = app_with(config);
    let enc = json!({"mode": "customer-managed", "key_name": "K", "ctx": {"t": "1"}});
    let w = json!({"upsert_rows": [{"id": 1}], "encryption": enc});
    assert_eq!(call(&app, "POST", "/v2/namespaces/a", Some(w)).await.0, 200);
    let (_, m) = call(&app, "GET", "/v2/namespaces/a/metadata", None).await;
    assert_eq!(m["encryption"], enc);
}

#[tokio::test]
async fn p02_ac4_fault_429_namespace_answers_429_on_every_route() {
    let (mock, app) = app();
    for (m, p) in [
        ("POST", "/v2/namespaces/fault-429-x"),
        ("POST", "/v2/namespaces/fault-429-x/query"),
        ("GET", "/v2/namespaces/fault-429-x/metadata"),
        ("DELETE", "/v2/namespaces/fault-429-x"),
        ("GET", "/v1/namespaces/fault-429-x/schema"),
    ] {
        let (status, r) = call(&app, m, p, Some(json!({"bad": "body"}))).await;
        assert_eq!(status, 429, "{m} {p}");
        assert_eq!(r["status"], "error");
    }
    let (status, _) = call(&app, "GET", "/v2/namespaces/fault-503-x/metadata", None).await;
    assert_eq!(status, 503);
    assert_eq!(mock.recorded().len(), 6);
}

#[tokio::test]
async fn a_request_without_a_bearer_key_is_401_and_recorded() {
    let (mock, app) = app();
    for auth in [None, Some("Basic x"), Some("Bearer ")] {
        let mut req = Request::get("/v2/namespaces/a/metadata");
        if let Some(a) = auth {
            req = req.header("authorization", a);
        }
        let r = app
            .clone()
            .oneshot(req.body(axum::body::Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(r.status(), 401, "{auth:?}");
    }
    assert_eq!(mock.recorded().len(), 3);
}

#[tokio::test]
async fn reset_namespaces_ask_the_server_to_drop_the_connection() {
    let (_, app) = app();
    let r = send(&app, "GET", "/v2/namespaces/reset-x/metadata", None).await;
    assert_eq!(r.status(), 502);
    assert_eq!(
        r.extensions().get::<ResetConnection>(),
        Some(&ResetConnection)
    );
}

#[tokio::test(start_paused = true)]
#[allow(clippy::disallowed_methods)] // tokio's paused clock, not the real one
async fn slow_namespaces_wait_before_answering() {
    let (_, app) = app();
    let start = tokio::time::Instant::now();
    let (status, _) = call(&app, "GET", "/v2/namespaces/slow-250-x/metadata", None).await;
    assert_eq!(status, 404);
    assert_eq!(start.elapsed(), Duration::from_millis(250));
}

/// P02-AC5: with `MOCK_LATENCY_MS=5`, 100 queries have a p50 of 5 to 6 ms.
/// Here on tokio's paused clock; `tpx-testkit`'s `mocks` tier measures the
/// same against the container on the real one.
#[tokio::test(start_paused = true)]
#[allow(clippy::disallowed_methods)] // tokio's paused clock, not the real one
async fn p02_ac5_fixed_latency_sets_the_query_p50() {
    let config = Config::from_env(|k| (k == "MOCK_LATENCY_MS").then(|| "5".to_owned())).unwrap();
    let (_, app) = app_with(config);
    call(
        &app,
        "POST",
        "/v2/namespaces/a",
        Some(json!({"upsert_rows": [{"id": 1}]})),
    )
    .await;
    let mut samples = Vec::new();
    for _ in 0..100 {
        let start = tokio::time::Instant::now();
        let (status, _) = call(
            &app,
            "POST",
            "/v2/namespaces/a/query",
            Some(json!({"rank_by": ["id", "asc"]})),
        )
        .await;
        assert_eq!(status, 200);
        samples.push(start.elapsed());
    }
    samples.sort();
    let p50 = samples[50];
    assert!(
        p50 >= Duration::from_millis(5) && p50 < Duration::from_millis(6),
        "{p50:?}"
    );
}

#[tokio::test]
#[allow(clippy::many_single_char_names)]
async fn every_route_answers_through_the_router() {
    let (_, app) = app();
    let w = json!({"upsert_rows": [{"id": 1, "t": "x"}]});
    assert_eq!(
        call(&app, "POST", "/v2/namespaces/src", Some(w)).await.0,
        200
    );
    let q = json!({"queries": [{"rank_by": ["id", "asc"]}]});
    let (s, r) = call(&app, "POST", "/v2/namespaces/src/query", Some(q)).await;
    assert_eq!(
        (s, r["results"][0]["rows"][0]["id"].clone()),
        (200, json!(1))
    );
    let explain = json!({"rank_by": ["id", "asc"]});
    assert_eq!(
        call(
            &app,
            "POST",
            "/v2/namespaces/src/explain_query",
            Some(explain)
        )
        .await
        .0,
        200
    );
    let (s, r) = call(
        &app,
        "POST",
        "/v2/namespaces/dst/async",
        Some(json!({"source_namespace": "src"})),
    )
    .await;
    assert_eq!(s, 202);
    let poll = format!(
        "/v1/namespaces/dst/operations/{}",
        r["token"].as_str().unwrap()
    );
    let (s, op) = call(&app, "GET", &poll, None).await;
    assert_eq!((s, op["status"].clone()), (200, json!("finished")));
    let r = send(
        &app,
        "POST",
        "/v2/namespaces/dst/async",
        Some(r#"{"source_namespace":"src"}"#),
    )
    .await;
    assert!(
        r.headers()[header::LOCATION]
            .to_str()
            .unwrap()
            .starts_with("/v1/namespaces/dst/operations/")
    );
}

#[tokio::test]
#[allow(clippy::many_single_char_names, clippy::too_many_lines)] // one call per route
async fn metadata_schema_and_admin_routes_answer_through_the_router() {
    let (_, app) = app();
    let w = json!({"upsert_rows": [{"id": 1, "t": "x"}]});
    assert_eq!(
        call(&app, "POST", "/v2/namespaces/src", Some(w)).await.0,
        200
    );
    let copy = json!({"copy_from_namespace": "src"});
    assert_eq!(
        call(&app, "POST", "/v2/namespaces/dst", Some(copy)).await.0,
        200
    );
    let (s, m) = call(
        &app,
        "PATCH",
        "/v1/namespaces/dst/metadata",
        Some(json!({"read_only": true})),
    )
    .await;
    assert_eq!((s, m["read_only"].clone()), (200, json!(true)));
    let (s, sc) = call(
        &app,
        "POST",
        "/v1/namespaces/src/schema",
        Some(json!({"n": "int"})),
    )
    .await;
    assert_eq!((s, sc["n"]["type"].clone()), (200, json!("int")));
    let (s, sc) = call(&app, "GET", "/v1/namespaces/src/schema", None).await;
    assert_eq!((s, sc["t"]["type"].clone()), (200, json!("string")));
    assert_eq!(
        call(&app, "GET", "/v1/namespaces/src/hint_cache_warm", None)
            .await
            .0,
        202
    );
    assert_eq!(
        call(
            &app,
            "POST",
            "/v1/namespaces/src/_debug/recall",
            Some(json!({}))
        )
        .await
        .0,
        200
    );
    let (s, l) = call(&app, "GET", "/v1/namespaces?prefix=d", None).await;
    assert_eq!((s, l["namespaces"].clone()), (200, json!([{"id": "dst"}])));
    assert_eq!(
        call(&app, "DELETE", "/v2/namespaces/src", None).await.0,
        200
    );
    assert_eq!(
        call(&app, "DELETE", "/v2/namespaces/src", None).await.0,
        404
    );
    assert_eq!(
        call(&app, "GET", "/v2/namespaces/src/metadata", None)
            .await
            .0,
        404
    );
    assert_eq!(call(&app, "GET", "/nope", None).await.0, 404);
}

#[tokio::test]
async fn control_routes_are_not_recorded_and_reset_clears_everything() {
    let (mock, app) = app();
    call(
        &app,
        "POST",
        "/v2/namespaces/a",
        Some(json!({"upsert_rows": [{"id": 1}]})),
    )
    .await;
    let r = send(&app, "GET", "/_mock/health", None).await;
    assert_eq!(r.status(), 200);
    let (_, all) = call(&app, "GET", "/_mock/requests", None).await;
    let req = &all["requests"][0];
    assert_eq!(all["requests"].as_array().unwrap().len(), 1);
    assert_eq!(
        req["headers"][0],
        json!(["authorization", "Bearer upstream"])
    );
    assert_eq!(req["body"]["upsert_rows"][0]["id"], 1);
    assert_eq!(
        send(&app, "DELETE", "/_mock/requests", None).await.status(),
        204
    );
    assert!(mock.recorded().is_empty());
    assert_eq!(
        call(&app, "GET", "/v2/namespaces/a/metadata", None).await.0,
        404
    );
    assert_eq!(mock.config().context_field, CTX);
    assert!(format!("{mock:?}").contains("Mock"));
}

#[tokio::test]
async fn a_sink_answers_every_route_without_validating_or_recording() {
    let (mock, app) = app_with(Config {
        sink: true,
        ..Config::default()
    });
    // Not a valid write: the sink never reads it as one.
    let (status, body) = call(&app, "POST", "/v2/namespaces/ns", Some(json!({"nope": 1}))).await;
    assert_eq!(status, 200);
    assert_eq!(body["status"], "OK");
    let (status, body) = call(&app, "POST", "/v2/namespaces/ns/query", Some(json!({}))).await;
    assert_eq!((status, body["rows"].clone()), (200, json!([])));
    assert!(mock.recorded().is_empty());
    let (status, _) = call(&app, "GET", "/not/a/route", None).await;
    assert_eq!(status, 404, "only turbopuffer routes are sunk");
    let (status, _) = call(&app, "GET", "/_mock/health", None).await;
    assert_eq!(status, 200, "control routes still answer");
}
