//! `(method, :path)` to a [`Route`]. Exact segment matching on bytes; no
//! decoding, no normalisation. A path that needs either is not one turbopuffer
//! documents, so it is refused rather than interpreted.

use tpx_core::{LogicalNamespace, OperationToken, Route};

/// A classified request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Classified {
    /// The route.
    pub route: Route,
    /// The namespace from the path; `None` only for [`Route::List`].
    pub namespace: Option<LogicalNamespace>,
    /// The operation token, for [`Route::PollOperation`] only.
    pub operation: Option<OperationToken>,
}

/// The path without its query string.
pub(crate) fn split_query(path: &str) -> (&str, Option<&str>) {
    match path.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (path, None),
    }
}

/// Classify a request, or `None` for anything outside the route table
/// (answered with a local 404 `route_not_supported`).
///
/// `path` is the HTTP/2 `:path`, query string included. Methods are matched
/// exactly and case-sensitively. A percent-encoded byte, `.` or `..`, an empty
/// segment or a trailing slash anywhere before the query string means `None`.
#[must_use]
pub fn classify(method: &str, path: &str) -> Option<Classified> {
    let (path, _) = split_query(path);
    if path.contains('#') {
        return None;
    }
    let (v1, rest) = if let Some(rest) = path.strip_prefix("/v1/namespaces") {
        (true, rest)
    } else {
        (false, path.strip_prefix("/v2/namespaces")?)
    };
    if rest.is_empty() {
        return (v1 && method == "GET").then_some(Classified {
            route: Route::List,
            namespace: None,
            operation: None,
        });
    }
    let mut segs = rest.strip_prefix('/')?.split('/');
    let ns = segs.next()?;
    let a = segs.next();
    let b = segs.next();
    if segs.next().is_some() {
        return None;
    }
    let route = if v1 {
        v1_route(method, a, b)?
    } else {
        v2_route(method, a, b)?
    };
    let namespace = LogicalNamespace::parse(ns).ok()?;
    let operation = match route {
        Route::PollOperation => Some(OperationToken::parse(b?).ok()?),
        _ => None,
    };
    Some(Classified {
        route,
        namespace: Some(namespace),
        operation,
    })
}

fn v2_route(method: &str, a: Option<&str>, b: Option<&str>) -> Option<Route> {
    if b.is_some() {
        return None;
    }
    Some(match (method, a) {
        ("POST", None) => Route::Write,
        ("DELETE", None) => Route::DeleteNamespace,
        ("POST", Some("async")) => Route::AsyncCopy,
        ("POST", Some("query")) => Route::Query,
        ("POST", Some("explain_query")) => Route::ExplainQuery,
        ("GET", Some("metadata")) => Route::GetMetadata,
        _ => return None,
    })
}

fn v1_route(method: &str, a: Option<&str>, b: Option<&str>) -> Option<Route> {
    Some(match (method, a?, b) {
        ("GET", "schema", None) => Route::GetSchema,
        ("POST", "schema", None) => Route::UpdateSchema,
        ("GET", "metadata", None) => Route::GetMetadata,
        ("PATCH", "metadata", None) => Route::PatchMetadata,
        ("GET", "hint_cache_warm", None) => Route::HintCacheWarm,
        ("POST", "_debug", Some("recall")) => Route::Recall,
        ("GET", "operations", Some(_)) => Route::PollOperation,
        _ => return None,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use proptest::prelude::*;

    /// Every row of the route table, as (method, path, route).
    pub(crate) const TABLE: &[(&str, &str, Route)] = &[
        ("POST", "/v2/namespaces/orders", Route::Write),
        ("POST", "/v2/namespaces/orders/async", Route::AsyncCopy),
        ("POST", "/v2/namespaces/orders/query", Route::Query),
        (
            "POST",
            "/v2/namespaces/orders/explain_query",
            Route::ExplainQuery,
        ),
        ("DELETE", "/v2/namespaces/orders", Route::DeleteNamespace),
        ("GET", "/v1/namespaces/orders/schema", Route::GetSchema),
        ("POST", "/v1/namespaces/orders/schema", Route::UpdateSchema),
        ("GET", "/v2/namespaces/orders/metadata", Route::GetMetadata),
        ("GET", "/v1/namespaces/orders/metadata", Route::GetMetadata),
        (
            "PATCH",
            "/v1/namespaces/orders/metadata",
            Route::PatchMetadata,
        ),
        (
            "GET",
            "/v1/namespaces/orders/hint_cache_warm",
            Route::HintCacheWarm,
        ),
        ("POST", "/v1/namespaces/orders/_debug/recall", Route::Recall),
        (
            "GET",
            "/v1/namespaces/orders/operations/tpuf-abc123",
            Route::PollOperation,
        ),
        ("GET", "/v1/namespaces", Route::List),
    ];

    const METHODS: &[&str] = &["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD", "OPTIONS"];

    #[test]
    fn p03_ac1_every_route_in_the_table_classifies() {
        for (method, path, route) in TABLE {
            let c = classify(method, path).unwrap_or_else(|| panic!("{method} {path}"));
            assert_eq!(c.route, *route, "{method} {path}");
            if *route == Route::List {
                assert_eq!(c.namespace, None);
            } else {
                assert_eq!(c.namespace.unwrap().as_str(), "orders", "{method} {path}");
            }
            let with_query = classify(method, &format!("{path}?x=1&y=%2F")).unwrap();
            assert_eq!(with_query.route, *route);
        }
        let poll = classify("GET", "/v1/namespaces/orders/operations/tpuf-abc123").unwrap();
        assert_eq!(poll.operation.unwrap().as_str(), "tpuf-abc123");
        assert!(
            Route::ALL
                .iter()
                .all(|r| TABLE.iter().any(|(_, _, t)| t == r))
        );
    }

    #[test]
    fn p03_ac1_anything_else_is_none() {
        // Every other method on every table path.
        for (method, path, _) in TABLE {
            for m in METHODS {
                let hit = TABLE.iter().any(|(tm, tp, _)| tm == m && tp == path);
                assert_eq!(classify(m, path).is_some(), hit, "{m} {path}");
            }
            assert!(classify(&method.to_lowercase(), path).is_none(), "{path}");
        }
        for path in [
            "/",
            "",
            "v2/namespaces/orders",
            "/v2/namespaces",
            "/v1/namespaces/",
            "/v2/namespaces/orders/",
            "/v2/namespaces/orders/query/",
            "/v2/namespaces/orders/query/extra",
            "/v2/namespaces//query",
            "/v2/namespaces/orders//query",
            "/v1/namespaces/orders/_debug",
            "/v1/namespaces/orders/_debug/recall/x",
            "/v1/namespaces/orders/operations",
            "/v1/namespaces/orders/operations/",
            "/v1/namespaces/orders/operations/a/b",
            "/v1/namespaces/orders/operations/a%2Fb",
            "/v2/namespaces/orders/schema",
            "/v1/namespaces/orders/query",
            "/v2/namespaces/orders/hint_cache_warm",
            "/v3/namespaces/orders/query",
            "/v2/namespacesx/orders/query",
            "/v2/namespaces/orders#query",
            "/v2/namespaces/orders/query#x",
            "//v2/namespaces/orders/query",
            "/V2/namespaces/orders/query",
            "/v2/namespaces/orders/QUERY",
        ] {
            for m in METHODS {
                assert!(classify(m, path).is_none(), "{m} {path}");
            }
        }
        // Export, and the v1 write and query, are not in the table.
        assert!(classify("GET", "/v1/namespaces/orders").is_none());
        assert!(classify("POST", "/v1/namespaces/orders").is_none());
        assert!(classify("POST", "/v1/namespaces/orders/query").is_none());
        assert!(classify("DELETE", "/v1/namespaces/orders").is_none());
        assert!(classify("GET", "/v1/namespaces?prefix=a").is_some());
        assert!(classify("POST", "/v1/namespaces").is_none());
    }

    #[test]
    fn p03_ac3_encoded_slash_or_dot_dot_is_none() {
        for ns in [
            "a%2Fb", "a%2fb", "%2E%2E", "%2e%2e", "..", ".", "%2E", "a%00b", "%61",
        ] {
            for (method, path, route) in TABLE {
                if *route == Route::List {
                    continue;
                }
                let p = path.replacen("orders", ns, 1);
                assert!(classify(method, &p).is_none(), "{method} {p}");
            }
        }
        assert!(classify("POST", "/v2/namespaces/../query").is_none());
        assert!(classify("POST", "/v2/namespaces/a/../b/query").is_none());
    }

    #[test]
    fn empty_and_overlong_namespaces_are_none() {
        let long = "a".repeat(129);
        assert!(classify("POST", &format!("/v2/namespaces/{long}/query")).is_none());
        let max = "a".repeat(128);
        assert!(classify("POST", &format!("/v2/namespaces/{max}/query")).is_some());
        assert!(classify("POST", "/v2/namespaces/").is_none());
        assert!(classify("POST", "/v2/namespaces/?x=1").is_none());
        assert!(classify("POST", "/v2/namespaces/a b/query").is_none());
        let token = "t".repeat(257);
        assert!(classify("GET", &format!("/v1/namespaces/a/operations/{token}")).is_none());
    }

    proptest! {
        #[test]
        fn classify_is_total_and_the_namespace_is_the_third_segment(
            method in prop::sample::select(METHODS),
            path in "(/v[12]/namespaces)?(/[A-Za-z0-9%._/?#-]{0,20}){0,4}",
        ) {
            if let Some(c) = classify(method, &path) {
                let (p, _) = split_query(&path);
                let third = p.split('/').nth(3);
                prop_assert_eq!(c.namespace.as_ref().map(LogicalNamespace::as_str), third);
            }
        }

        #[test]
        fn arbitrary_bytes_never_panic(method in ".{0,8}", path in ".{0,64}") {
            let _ = classify(&method, &path);
        }
    }
}
