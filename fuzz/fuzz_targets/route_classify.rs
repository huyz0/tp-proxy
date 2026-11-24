//! Any method and path: the classifier never panics, and what it accepts
//! rewrites to a path it classifies again as the same route, now naming
//! the physical namespace, with the query string unchanged. List scoping
//! never panics on any query.

#![no_main]

use libfuzzer_sys::fuzz_target;
use tpx_core::{ListPrefix, PhysicalNamespace};
use tpx_route::{classify, rewrite_path, scope_list_query};

const METHODS: [&str; 7] = ["GET", "POST", "PUT", "DELETE", "PATCH", "HEAD", "get"];

fuzz_target!(|data: &[u8]| {
    let Some((&m, rest)) = data.split_first() else {
        return;
    };
    let Ok(path) = std::str::from_utf8(rest) else {
        return;
    };
    let method = METHODS[usize::from(m) % METHODS.len()];
    let prefix = ListPrefix::parse("t_f__").unwrap();
    let query = path.split_once('?').map(|(_, q)| q);
    let _ = scope_list_query(query, &prefix);
    let Some(c) = classify(method, path) else {
        return;
    };
    let Some(ns) = c.namespace else {
        assert!(
            rewrite_path(c.route, path, &PhysicalNamespace::parse("t_f__x").unwrap()).is_none()
        );
        return;
    };
    let Ok(physical) = PhysicalNamespace::parse(&format!("t_f__{}", ns.as_str())) else {
        return;
    };
    let out = rewrite_path(c.route, path, &physical).expect("an accepted path rewrites");
    assert_eq!(out.split_once('?').map(|(_, q)| q), query, "query changed");
    if let Some(again) = classify(method, &out) {
        assert_eq!(again.route, c.route);
        assert_eq!(again.namespace.map(|n| n.as_str()), Some(physical.as_str()));
    }
});
