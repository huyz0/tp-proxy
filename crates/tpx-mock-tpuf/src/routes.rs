//! The route table: every turbopuffer route the proxy forwards, plus the
//! mock's own `/_mock/*` control routes.

use axum::http::Method;

/// A classified request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    /// `GET /v1/namespaces`.
    List,
    /// `POST /v2/namespaces/{ns}`.
    Write(String),
    /// `DELETE /v2/namespaces/{ns}`.
    DeleteNamespace(String),
    /// `POST /v2/namespaces/{ns}/query`.
    Query(String),
    /// `POST /v2/namespaces/{ns}/explain_query`.
    ExplainQuery(String),
    /// `POST /v2/namespaces/{ns}/async`.
    AsyncCopy(String),
    /// `GET /v2/namespaces/{ns}/metadata`.
    GetMetadata(String),
    /// `PATCH /v1/namespaces/{ns}/metadata`.
    PatchMetadata(String),
    /// `GET /v1/namespaces/{ns}/schema`.
    GetSchema(String),
    /// `POST /v1/namespaces/{ns}/schema`.
    UpdateSchema(String),
    /// `GET /v1/namespaces/{ns}/hint_cache_warm`.
    HintCacheWarm(String),
    /// `POST /v1/namespaces/{ns}/_debug/recall`.
    Recall(String),
    /// `GET /v1/namespaces/{ns}/operations/{token}`.
    PollOperation(String, String),
    /// `GET /_mock/requests`: everything recorded so far.
    MockRequests,
    /// `DELETE /_mock/requests`: forget the recording and every namespace.
    MockReset,
    /// `GET /_mock/health`: readiness.
    MockHealth,
}

impl Route {
    /// The namespace the route targets, if it targets one.
    #[must_use]
    pub fn namespace(&self) -> Option<&str> {
        match self {
            Self::Write(ns)
            | Self::DeleteNamespace(ns)
            | Self::Query(ns)
            | Self::ExplainQuery(ns)
            | Self::AsyncCopy(ns)
            | Self::GetMetadata(ns)
            | Self::PatchMetadata(ns)
            | Self::GetSchema(ns)
            | Self::UpdateSchema(ns)
            | Self::HintCacheWarm(ns)
            | Self::Recall(ns)
            | Self::PollOperation(ns, _) => Some(ns),
            Self::List | Self::MockRequests | Self::MockReset | Self::MockHealth => None,
        }
    }

    /// Whether this is one of the mock's control routes, which are neither
    /// recorded nor delayed nor faulted.
    #[must_use]
    pub fn is_control(&self) -> bool {
        matches!(
            self,
            Self::MockRequests | Self::MockReset | Self::MockHealth
        )
    }
}

/// Classify `method` and `path` (no query string). `None` is a 404.
#[must_use]
pub fn classify(method: &Method, path: &str) -> Option<Route> {
    let segs: Vec<&str> = path.strip_prefix('/')?.split('/').collect();
    let m = method.as_str();
    let ns = |s: &str| (!s.is_empty()).then(|| s.to_owned());
    Some(match (m, segs.as_slice()) {
        ("GET", ["v1", "namespaces"]) => Route::List,
        ("POST", ["v2", "namespaces", n]) => Route::Write(ns(n)?),
        ("DELETE", ["v2", "namespaces", n]) => Route::DeleteNamespace(ns(n)?),
        ("POST", ["v2", "namespaces", n, "query"]) => Route::Query(ns(n)?),
        ("POST", ["v2", "namespaces", n, "explain_query"]) => Route::ExplainQuery(ns(n)?),
        ("POST", ["v2", "namespaces", n, "async"]) => Route::AsyncCopy(ns(n)?),
        ("GET", ["v1" | "v2", "namespaces", n, "metadata"]) => Route::GetMetadata(ns(n)?),
        ("PATCH", ["v1", "namespaces", n, "metadata"]) => Route::PatchMetadata(ns(n)?),
        ("GET", ["v1", "namespaces", n, "schema"]) => Route::GetSchema(ns(n)?),
        ("POST", ["v1", "namespaces", n, "schema"]) => Route::UpdateSchema(ns(n)?),
        ("GET", ["v1", "namespaces", n, "hint_cache_warm"]) => Route::HintCacheWarm(ns(n)?),
        ("POST", ["v1", "namespaces", n, "_debug", "recall"]) => Route::Recall(ns(n)?),
        ("GET", ["v1", "namespaces", n, "operations", t]) if !t.is_empty() => {
            Route::PollOperation(ns(n)?, (*t).to_owned())
        }
        ("GET", ["_mock", "requests"]) => Route::MockRequests,
        ("DELETE", ["_mock", "requests"]) => Route::MockReset,
        ("GET", ["_mock", "health"]) => Route::MockHealth,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(clippy::too_many_lines)] // one row per route
    fn every_route_classifies_with_its_namespace() {
        let cases = [
            ("GET", "/v1/namespaces", Route::List),
            ("POST", "/v2/namespaces/a", Route::Write("a".into())),
            (
                "DELETE",
                "/v2/namespaces/a",
                Route::DeleteNamespace("a".into()),
            ),
            ("POST", "/v2/namespaces/a/query", Route::Query("a".into())),
            (
                "POST",
                "/v2/namespaces/a/explain_query",
                Route::ExplainQuery("a".into()),
            ),
            (
                "POST",
                "/v2/namespaces/a/async",
                Route::AsyncCopy("a".into()),
            ),
            (
                "GET",
                "/v2/namespaces/a/metadata",
                Route::GetMetadata("a".into()),
            ),
            (
                "GET",
                "/v1/namespaces/a/metadata",
                Route::GetMetadata("a".into()),
            ),
            (
                "PATCH",
                "/v1/namespaces/a/metadata",
                Route::PatchMetadata("a".into()),
            ),
            (
                "GET",
                "/v1/namespaces/a/schema",
                Route::GetSchema("a".into()),
            ),
            (
                "POST",
                "/v1/namespaces/a/schema",
                Route::UpdateSchema("a".into()),
            ),
            (
                "GET",
                "/v1/namespaces/a/hint_cache_warm",
                Route::HintCacheWarm("a".into()),
            ),
            (
                "POST",
                "/v1/namespaces/a/_debug/recall",
                Route::Recall("a".into()),
            ),
            (
                "GET",
                "/v1/namespaces/a/operations/t1",
                Route::PollOperation("a".into(), "t1".into()),
            ),
            ("GET", "/_mock/requests", Route::MockRequests),
            ("DELETE", "/_mock/requests", Route::MockReset),
            ("GET", "/_mock/health", Route::MockHealth),
        ];
        for (m, p, want) in cases {
            let got = classify(&m.parse().unwrap(), p).unwrap();
            assert_eq!(got, want, "{m} {p}");
            let has_ns = !matches!(
                got,
                Route::List | Route::MockRequests | Route::MockReset | Route::MockHealth
            );
            assert_eq!(got.namespace().is_some(), has_ns);
            assert_eq!(got.is_control(), p.starts_with("/_mock"));
        }
    }

    #[test]
    fn every_operation_in_the_openapi_spec_is_served() {
        let doc = crate::spec::document().unwrap();
        let ops = crate::spec::operations(&doc);
        assert!(ops.len() >= 15, "{ops:?}");
        for (method, path) in ops {
            let concrete = path.replace("{namespace}", "ns").replace("{token}", "t");
            assert!(
                classify(&method.parse().unwrap(), &concrete).is_some(),
                "openapi.yml declares {method} {path}, which the mock does not serve"
            );
        }
    }

    #[test]
    fn other_methods_and_paths_are_unrouted() {
        for (m, p) in [
            ("GET", "/v2/namespaces/a"),
            ("PUT", "/v2/namespaces/a"),
            ("POST", "/v2/namespaces/"),
            ("POST", "/v2/namespaces/a/query/x"),
            ("GET", "/v1/namespaces/a/operations/"),
            ("GET", "v1/namespaces"),
            ("GET", "/"),
        ] {
            assert_eq!(classify(&m.parse().unwrap(), p), None, "{m} {p}");
        }
    }
}
