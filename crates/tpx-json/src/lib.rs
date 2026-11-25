//! Incremental top-level JSON scanner and splicer. Pure.
//!
//! A write body can be hundreds of megabytes, so the proxy never holds one
//! whole (ADR 0010). [`Scanner`] is fed the body a chunk at a time and hands
//! back the bytes to forward for each chunk, usually the chunk itself. On the
//! way it:
//!
//! - checks that the body is one JSON object (ADR 0021 says how strictly);
//! - reports each top-level key once its value has ended;
//! - refuses top-level keys the [`Rules`] forbid, such as `encryption`;
//! - inserts a member, such as the tenant's encryption object, before the
//!   first token after the opening brace;
//! - rewrites the values of the keys the [`Rules`] name, such as
//!   `copy_from_namespace`, through a [`SourceMap`], dropping
//!   `source_api_key`.
//!
//! ```
//! use std::sync::Arc;
//! use tpx_json::{Rules, Scanner, NoSources};
//!
//! let mut s = Scanner::with(
//!     Arc::new(Rules::turbopuffer_write()),
//!     Some(br#""encryption":{"mode":"customer-managed"}"#.to_vec().into()),
//!     NoSources,
//! );
//! let mut out = Vec::new();
//! for chunk in [&b"{\"upsert_ro"[..], b"ws\":[]}"] {
//!     out.extend_from_slice(s.feed(chunk)?.bytes());
//! }
//! s.finish()?;
//! assert_eq!(out, br#"{"encryption":{"mode":"customer-managed"},"upsert_rows":[]}"#);
//! # Ok::<(), tpx_json::ScanError>(())
//! ```

mod emit;
mod error;
mod lex;
mod output;
mod rules;
mod scanner;
mod source;
mod structural;

pub use error::ScanError;
pub use lex::MAX_DEPTH;
pub use output::{Output, Span, TopLevelKey};
pub use rules::{KEY_CAP, NoSources, REWRITE_VALUE_CAP, Rules, SourceMap};
pub use scanner::{ScanBuffers, Scanner, wipe, wipe_grown};

#[cfg(test)]
mod tests;
