//! Which route a request takes: the table, then the operator's
//! `pass_through` rules.

use tpx_core::Route;
use tpx_route::{Classified, PassThrough, classify};

use crate::RequestHeaders;

/// The route table first; only a request it refuses is checked against the
/// operator's `pass_through` rules (ADR 0030), so a routed request never
/// pays for them and a namespace path never reaches them.
pub(crate) fn classified<'h>(
    headers: &'h RequestHeaders,
    pass: &PassThrough,
) -> Option<Classified<'h>> {
    let (method, path) = (headers.get_str(":method")?, headers.get_str(":path")?);
    classify(method, path).or_else(|| {
        pass.matches(method, path).then_some(Classified {
            route: Route::PassThrough,
            namespace: None,
            operation: None,
        })
    })
}

#[cfg(test)]
#[path = "pass_through_tests.rs"]
mod pass_through_tests;
