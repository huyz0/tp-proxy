//! Route classifier, path and list rewrite, response name mapping. Pure.
//!
//! Everything here runs per request on an Envoy worker, so the request-side
//! functions work on borrowed text and allocate at most the rewritten path.

mod classify;

pub use classify::{Classified, classify};
