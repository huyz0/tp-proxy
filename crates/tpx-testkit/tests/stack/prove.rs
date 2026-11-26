//! Stacks broken on purpose, for prove mode (P12): each check must fail
//! against one.

use super::{Backend, Stack, Tuning, up_configured};

/// Prove mode for the log scan: Envoy logging every request's headers at
/// debug level, as a careless deploy might. Its log then holds the client
/// token. (The upstream key is set by the cluster's upstream filter, after
/// the router's debug lines, so it is not there to find.)
pub async fn up_logging_headers(test: &str) -> Stack {
    let tune = Tuning {
        envoy_args: vec![
            "--component-log-level".into(),
            "http:debug,router:debug".into(),
        ],
        ..Tuning::default()
    };
    up_configured(Backend::from_env(), test, false, true, None, &tune).await
}
