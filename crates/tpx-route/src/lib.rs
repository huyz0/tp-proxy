//! Route classifier, path and list rewrite, response name mapping. Pure.
//!
//! Everything here runs per request on an Envoy worker, so the request-side
//! functions work on borrowed text and allocate at most the rewritten path.

mod classify;
mod list;
mod rewrite;

pub use classify::{Classified, classify};
pub use list::{rewrite_list_path, scope_list_query};
pub use rewrite::rewrite_path;
