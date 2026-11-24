//! Stacks broken on purpose, for prove mode (P12): each check must fail
//! against one.

use super::{Backend, Stack, up_configured};

/// Prove mode for the log scan: Envoy logging every request's headers at
/// debug level, as a careless deploy might. Its log then holds the client
/// token. (The upstream key is set by the cluster's upstream filter, after
/// the router's debug lines, so it is not there to find.)
pub async fn up_logging_headers(test: &str) -> Stack {
    let args = ["--component-log-level", "http:debug,router:debug"];
    up_configured(Backend::Module, test, false, true, None, &args).await
}
