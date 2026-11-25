//! Replace the namespace segment of a classified path with the physical
//! namespace, the query string copied byte for byte: into a new string
//! sized up front (`rewrite_path`), or into a caller's buffer, which
//! allocates only when it is too small (`rewrite_path_into`).

use tpx_core::{PhysicalNamespace, Route};

/// `/v1/namespaces/` and `/v2/namespaces/` are both this long.
const NS_START: usize = "/v2/namespaces/".len();

/// `path` with its namespace segment replaced by `physical`, or `None` if
/// `route` names no namespace or `path` does not have the classified shape.
///
/// Call only with a path [`crate::classify`] accepted; the check here is a
/// guard, not a second classifier.
#[must_use]
pub fn rewrite_path(route: Route, path: &str, physical: &PhysicalNamespace) -> Option<String> {
    let (head, tail) = split(route, path)?;
    let phys = physical.as_str();
    let mut out = String::with_capacity(head.len() + phys.len() + tail.len());
    out.push_str(head);
    out.push_str(phys);
    out.push_str(tail);
    Some(out)
}

/// [`rewrite_path`] into `out`, which is cleared first, so a caller can
/// reuse one buffer. `false`, with `out` empty, where `rewrite_path` gives
/// `None`.
pub fn rewrite_path_into(
    route: Route,
    path: &str,
    physical: &PhysicalNamespace,
    out: &mut String,
) -> bool {
    out.clear();
    let Some((head, tail)) = split(route, path) else {
        return false;
    };
    out.push_str(head);
    out.push_str(physical.as_str());
    out.push_str(tail);
    true
}

/// The path around its namespace segment: `/v2/namespaces/` and what follows
/// the segment.
fn split(route: Route, path: &str) -> Option<(&str, &str)> {
    if !route.has_namespace() {
        return None;
    }
    let head = path.get(..NS_START)?;
    if head != "/v1/namespaces/" && head != "/v2/namespaces/" {
        return None;
    }
    let rest = &path[NS_START..];
    let end = rest.find(['/', '?']).unwrap_or(rest.len());
    if end == 0 {
        return None;
    }
    Some((head, &rest[end..]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::classify;
    use proptest::prelude::*;

    fn phys(s: &str) -> PhysicalNamespace {
        PhysicalNamespace::parse(s).unwrap()
    }

    #[test]
    fn p03_ac2_rewrites_the_namespace_segment_and_keeps_the_query() {
        let out = rewrite_path(
            Route::Query,
            "/v2/namespaces/orders/query?x=1",
            &phys("t_acme__orders"),
        );
        assert_eq!(
            out.as_deref(),
            Some("/v2/namespaces/t_acme__orders/query?x=1")
        );
    }

    #[test]
    fn every_route_shape_rewrites() {
        let p = phys("t_acme__orders");
        for (path, want) in [
            ("/v2/namespaces/orders", "/v2/namespaces/t_acme__orders"),
            ("/v2/namespaces/orders?a", "/v2/namespaces/t_acme__orders?a"),
            (
                "/v1/namespaces/orders/operations/tok",
                "/v1/namespaces/t_acme__orders/operations/tok",
            ),
            (
                "/v1/namespaces/orders/_debug/recall",
                "/v1/namespaces/t_acme__orders/_debug/recall",
            ),
        ] {
            let route = classify(
                if path.contains("operations") {
                    "GET"
                } else {
                    "POST"
                },
                path,
            )
            .unwrap()
            .route;
            assert_eq!(rewrite_path(route, path, &p).as_deref(), Some(want));
        }
    }

    #[test]
    fn refuses_list_and_foreign_shapes() {
        let p = phys("x");
        assert_eq!(rewrite_path(Route::List, "/v1/namespaces", &p), None);
        assert_eq!(
            rewrite_path(Route::Query, "/v3/namespaces/a/query", &p),
            None
        );
        assert_eq!(
            rewrite_path(Route::Query, "/v2/namespaces//query", &p),
            None
        );
        assert_eq!(rewrite_path(Route::Query, "/v2/namespaces/", &p), None);
        assert_eq!(rewrite_path(Route::Query, "/v2", &p), None);
        assert_eq!(rewrite_path(Route::Query, "/v2/namespaces/?q", &p), None);
    }

    proptest! {
        #[test]
        fn rewritten_paths_classify_the_same_with_the_physical_name(
            idx in 0..crate::classify::tests::TABLE.len(),
            logical in "[a-z0-9_-]{1,20}",
            physical in "[A-Za-z0-9_.-]{1,40}",
            query in prop::option::of("[ -~]{0,30}"),
        ) {
            prop_assume!(physical != "." && physical != "..");
            let (method, template, route) = crate::classify::tests::TABLE[idx];
            prop_assume!(route != Route::List);
            let mut path = template.replacen("orders", &logical, 1);
            if let Some(q) = &query {
                path.push('?');
                path.push_str(q);
            }
            let before = classify(method, &path).unwrap();
            let out = rewrite_path(before.route, &path, &phys(&physical)).unwrap();
            let after = classify(method, &out).unwrap();
            prop_assert_eq!(after.route, before.route);
            let ns = after.namespace.unwrap();
            prop_assert_eq!(ns.as_str(), physical.as_str());
            prop_assert_eq!(
                crate::classify::split_query(&out).1,
                crate::classify::split_query(&path).1
            );
        }
    }

    #[test]
    fn rewriting_into_a_buffer_agrees_and_clears_it_first() {
        let p = phys("t_acme__orders");
        let mut out = String::from("left over");
        assert!(rewrite_path_into(
            Route::Query,
            "/v2/namespaces/orders/query?x=1",
            &p,
            &mut out
        ));
        assert_eq!(out, "/v2/namespaces/t_acme__orders/query?x=1");
        assert!(!rewrite_path_into(
            Route::List,
            "/v1/namespaces",
            &p,
            &mut out
        ));
        assert!(out.is_empty());
        out.push('x');
        assert!(!rewrite_path_into(Route::Query, "/v3/x", &p, &mut out));
        assert!(out.is_empty());
    }
}
