//! The mock as one axum handler: classify, delay, fault, validate, dispatch,
//! record.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime};

use axum::Router;
use axum::body::to_bytes;
use axum::extract::{Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};

use crate::config::Config;
use crate::error::ApiError;
use crate::faults::{self, Fault};
use crate::record::Recorded;
use crate::routes::{self, Route};
use crate::spec::{self, Body, Spec};
use crate::store::Store;
use crate::{meta, query, time, write};

/// Largest request body the mock reads: turbopuffer's 256 MiB write limit.
pub const MAX_BODY: usize = 256 << 20;

/// Response extension asking the server to drop the connection instead of
/// answering (`reset-*` namespaces). In-process callers see a 502.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ResetConnection;

type Clock = Box<dyn Fn() -> SystemTime + Send + Sync>;

/// The mock's whole state.
pub struct Mock {
    config: Config,
    spec: Spec,
    store: Mutex<Store>,
    recorded: Mutex<Vec<Recorded>>,
    now: Clock,
    precise: bool,
}

impl std::fmt::Debug for Mock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Mock")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

/// A poisoned lock only means another request panicked; the data is still
/// the mock's best knowledge, so keep serving it.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Mock {
    /// A mock with `config` and the real clock.
    ///
    /// # Errors
    ///
    /// `openapi.yml` does not load.
    pub fn new(config: Config) -> Result<Self, String> {
        Ok(Self {
            config,
            spec: Spec::load()?,
            store: Mutex::new(Store::default()),
            recorded: Mutex::new(Vec::new()),
            now: Box::new(time::system_now),
            precise: true,
        })
    }

    /// Wait on tokio's timer instead of a blocking-pool thread, so tests can
    /// pause the clock. tokio's timer has millisecond resolution and rounds
    /// up, which adds about a millisecond to every delay: fine for a test,
    /// wrong for the fixed latency of a perf run, so the binary never uses it.
    #[must_use]
    pub fn with_tokio_timer(mut self) -> Self {
        self.precise = false;
        self
    }

    /// Wait `d`: on a blocking-pool thread by default, which overshoots by
    /// tens of microseconds rather than tokio's millisecond.
    async fn delay(&self, d: Duration) {
        if self.precise {
            let _ = tokio::task::spawn_blocking(move || std::thread::sleep(d)).await;
        } else {
            tokio::time::sleep(d).await;
        }
    }

    /// Replace the clock that stamps `created_at` and `updated_at`.
    #[must_use]
    pub fn with_clock(mut self, now: impl Fn() -> SystemTime + Send + Sync + 'static) -> Self {
        self.now = Box::new(now);
        self
    }

    /// The configuration.
    pub fn config(&self) -> &Config {
        &self.config
    }

    /// Everything recorded so far.
    pub fn recorded(&self) -> Vec<Recorded> {
        lock(&self.recorded).clone()
    }

    /// The router serving every route.
    pub fn router(self: Arc<Self>) -> Router {
        Router::new().fallback(handle).with_state(self)
    }
}

async fn handle(State(mock): State<Arc<Mock>>, req: Request) -> Response {
    let (parts, body) = req.into_parts();
    let Ok(bytes) = to_bytes(body, MAX_BODY).await else {
        return ApiError::new(StatusCode::PAYLOAD_TOO_LARGE, "request body too large")
            .into_response();
    };
    let route = routes::classify(&parts.method, parts.uri.path());
    if let Some(r) = route.as_ref().filter(|r| r.is_control()) {
        return control(&mock, r);
    }
    if mock.config.sink && route.is_some() {
        return sink();
    }
    let mut rec = Recorded::new(&parts, &bytes);
    if !mock.config.latency.is_zero() {
        mock.delay(mock.config.latency).await;
    }
    let response = match route {
        None => ApiError::new(StatusCode::NOT_FOUND, "route not found").into_response(),
        Some(r) => respond(&mock, &r, &parts, &bytes)
            .await
            .unwrap_or_else(|e| {
                if e.message.starts_with("spec_violation") {
                    rec.violation = Some(e.message.clone());
                }
                e.into_response()
            }),
    };
    rec.status = response.status().as_u16();
    lock(&mock.recorded).push(rec);
    response
}

/// The answer to every turbopuffer route in sink mode: what a write
/// answers, with an empty result set for a query.
fn sink() -> Response {
    (
        [(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        )],
        r#"{"status":"OK","rows":[]}"#,
    )
        .into_response()
}

fn control(mock: &Mock, route: &Route) -> Response {
    match route {
        Route::MockRequests => {
            let all: Vec<Value> = lock(&mock.recorded)
                .iter()
                .map(Recorded::to_value)
                .collect();
            axum::Json(json!({ "requests": all })).into_response()
        }
        Route::MockReset => {
            lock(&mock.recorded).clear();
            *lock(&mock.store) = Store::default();
            StatusCode::NO_CONTENT.into_response()
        }
        _ => (StatusCode::OK, "ok").into_response(),
    }
}

async fn respond(
    mock: &Mock,
    route: &Route,
    parts: &Parts,
    bytes: &[u8],
) -> Result<Response, ApiError> {
    match route.namespace().and_then(faults::of) {
        Some(Fault::Status(code)) => {
            let status = StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
            return Err(ApiError::new(status, format!("fault injected: {code}")));
        }
        Some(Fault::Slow(d)) => mock.delay(d).await,
        Some(Fault::Reset) => {
            let mut r =
                ApiError::new(StatusCode::BAD_GATEWAY, "fault injected: reset").into_response();
            r.extensions_mut().insert(ResetConnection);
            return Ok(r);
        }
        None => {}
    }
    if !has_bearer(parts) {
        return Err(ApiError::new(
            StatusCode::UNAUTHORIZED,
            "missing bearer token",
        ));
    }
    let body: Value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(bytes)
            .map_err(|e| ApiError::spec_violation(&format!("body is not JSON: {e}")))?
    };
    if let Some(kind) = body_kind(route, &body) {
        mock.spec
            .validate(kind, &body)
            .map_err(|e| ApiError::spec_violation(&e))?;
    }
    dispatch(mock, route, parts.uri.query(), &body)
}

/// turbopuffer refuses a request without `Authorization: Bearer <key>`. The
/// mock checks only that a key is there: which key is the test's assertion,
/// made on the recording.
fn has_bearer(parts: &Parts) -> bool {
    parts
        .headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .is_some_and(|k| !k.trim().is_empty())
}

/// Which spec schema a route's body is checked against.
fn body_kind(route: &Route, body: &Value) -> Option<Body> {
    Some(match route {
        Route::Write(_) => Body::Write,
        Route::Query(_) if body.get("queries").is_some() => Body::MultiQuery,
        Route::Query(_) => Body::Query,
        Route::ExplainQuery(_) => Body::ExplainQuery,
        Route::AsyncCopy(_) => Body::AsyncCopy,
        Route::UpdateSchema(_) => Body::UpdateSchema,
        Route::PatchMetadata(_) => Body::PatchMetadata,
        Route::Recall(_) => Body::Recall,
        _ => return None,
    })
}

#[allow(clippy::unnecessary_wraps)] // keeps every dispatch arm one expression
fn ok(v: Value) -> Result<Response, ApiError> {
    Ok(axum::Json(v).into_response())
}

fn dispatch(
    mock: &Mock,
    route: &Route,
    query_string: Option<&str>,
    body: &Value,
) -> Result<Response, ApiError> {
    let ctx = mock.config.context_field.as_str();
    let now = (mock.now)();
    let mut store = lock(&mock.store);
    match route {
        Route::List => {
            let params: HashMap<String, String> =
                serde_urlencoded::from_str(query_string.unwrap_or_default())
                    .map_err(|e| ApiError::spec_violation(&format!("query string: {e}")))?;
            let get = |k: &str| params.get(k).map(String::as_str);
            spec::validate_list(get("page_size")).map_err(|e| ApiError::spec_violation(&e))?;
            ok(meta::list(
                &store,
                get("prefix"),
                get("cursor"),
                get("page_size"),
            ))
        }
        Route::Write(ns) => ok(write::apply(&mut store, ns, body, ctx, now)?),
        Route::DeleteNamespace(ns) => {
            store
                .namespaces
                .remove(ns)
                .ok_or_else(|| ApiError::no_namespace(ns))?;
            ok(json!({"status": "OK"}))
        }
        Route::Query(ns) => ok(query::run(store.get(ns)?, body)?),
        Route::ExplainQuery(ns) => store.get(ns).and_then(|_| ok(meta::explain())),
        Route::AsyncCopy(ns) => {
            let token = meta::start_copy(&mut store, ns, body, ctx, now)?;
            let location = format!("/v1/namespaces/{ns}/operations/{token}");
            let mut r = (StatusCode::ACCEPTED, axum::Json(json!({"token": token}))).into_response();
            if let Ok(v) = HeaderValue::from_str(&location) {
                r.headers_mut().insert(header::LOCATION, v);
            }
            Ok(r)
        }
        Route::GetMetadata(ns) => ok(meta::metadata(store.get(ns)?, ctx)),
        Route::PatchMetadata(ns) => {
            let n = store.get_mut(ns)?;
            meta::patch_metadata(n, body);
            ok(meta::metadata(n, ctx))
        }
        Route::GetSchema(ns) => ok(Value::Object(store.get(ns)?.effective_schema())),
        Route::UpdateSchema(ns) => ok(meta::update_schema(store.get_mut(ns)?, body)),
        Route::HintCacheWarm(ns) => store.get(ns).map(|_| {
            (
                StatusCode::ACCEPTED,
                axum::Json(json!({"status": "ACCEPTED"})),
            )
                .into_response()
        }),
        Route::Recall(ns) => ok(meta::recall(store.get(ns)?)),
        Route::PollOperation(ns, token) => ok(meta::poll(&store, ns, token)?),
        Route::MockRequests | Route::MockReset | Route::MockHealth => {
            Ok(StatusCode::NOT_FOUND.into_response())
        }
    }
}

#[cfg(test)]
#[path = "app_tests.rs"]
mod tests;
