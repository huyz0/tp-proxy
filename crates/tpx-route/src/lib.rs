//! Route classifier, path and list rewrite, response name mapping. Pure.
//!
//! Everything here runs per request on an Envoy worker. `classify` borrows
//! from the path and allocates nothing; each rewrite allocates its output path
//! once; local replies are static. Only the buffered list and metadata
//! responses parse JSON.

mod classify;
mod list;
mod location;
mod pass_through;
mod reply;
mod response;
mod rewrite;

pub use classify::{Classified, classify};
pub use list::{rewrite_list_path, scope_list_query};
pub use location::map_location;
pub use pass_through::{PassThrough, PatternError};
pub use reply::{CONTENT_TYPE, LocalReply, RETRY_AFTER_SECS, local_reply};
pub use response::{MapError, map_list_response, map_metadata_response};
pub use rewrite::{rewrite_path, rewrite_path_into};
