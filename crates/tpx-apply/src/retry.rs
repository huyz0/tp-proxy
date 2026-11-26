//! Retry with exponential backoff on the answers that mean "not now"
//! (429, 502, 503, 504) or a failed connection, and the request each
//! captured route makes. Moved from `tpx-replay` (P15.2), which re-exports
//! it.

use std::time::Duration;

use tpx_core::{LogicalNamespace, Route};

/// Backoff for retried sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Retry {
    /// The first wait.
    pub initial: Duration,
    /// The longest wait, before `retry-after`.
    pub max: Duration,
    /// Sends per record, at most, the first included.
    pub max_attempts: u32,
}

/// The method and path that send `route` to `target`, a namespace as the client named it.
#[must_use]
pub fn route_request(route: Route, target: &LogicalNamespace) -> Option<(&'static str, String)> {
    let ns = target.as_str();
    Some(match route {
        Route::Write => ("POST", format!("/v2/namespaces/{ns}")),
        Route::AsyncCopy => ("POST", format!("/v2/namespaces/{ns}/async")),
        Route::DeleteNamespace => ("DELETE", format!("/v2/namespaces/{ns}")),
        Route::UpdateSchema => ("POST", format!("/v1/namespaces/{ns}/schema")),
        Route::PatchMetadata => ("PATCH", format!("/v1/namespaces/{ns}/metadata")),
        Route::Query
        | Route::ExplainQuery
        | Route::GetSchema
        | Route::GetMetadata
        | Route::HintCacheWarm
        | Route::Recall
        | Route::PollOperation
        | Route::List
        | Route::PassThrough => return None,
    })
}

/// Statuses that are retried.
#[must_use]
pub const fn retried(status: u16) -> bool {
    matches!(status, 429 | 502 | 503 | 504)
}

/// The longest `retry-after` honoured, so a confused upstream cannot park
/// a namespace for a day.
pub const RETRY_AFTER_CAP: Duration = Duration::from_mins(5);

/// How long to wait before attempt `attempt + 1`, after `attempt` sends
/// (the first is 1): `initial` doubling to `max`, or `retry_after` when
/// that is longer.
#[must_use]
pub fn backoff(retry: &Retry, attempt: u32, retry_after: Option<Duration>) -> Duration {
    let doubled = retry
        .initial
        .saturating_mul(1u32 << attempt.saturating_sub(1).min(20));
    let wait = doubled.min(retry.max);
    retry_after
        .map(|r| r.min(RETRY_AFTER_CAP))
        .filter(|r| *r > wait)
        .unwrap_or(wait)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn retry(max_attempts: u32) -> Retry {
        Retry {
            initial: Duration::from_millis(100),
            max: Duration::from_millis(350),
            max_attempts,
        }
    }

    #[test]
    fn backoff_caps_retry_after_and_never_overflows() {
        let r = retry(5);
        assert_eq!(backoff(&r, 1, None), Duration::from_millis(100));
        assert_eq!(backoff(&r, 64, None), Duration::from_millis(350));
        assert_eq!(
            backoff(&r, 1, Some(Duration::from_hours(24))),
            RETRY_AFTER_CAP
        );
        assert_eq!(
            backoff(&r, 3, Some(Duration::from_millis(1))),
            Duration::from_millis(350)
        );
    }

    #[test]
    fn every_captured_route_has_a_request_and_tpx_route_classifies_it_back() {
        let target = LogicalNamespace::parse("orders_copy").unwrap();
        for route in Route::ALL {
            let made = route_request(route, &target);
            assert_eq!(made.is_some(), route.is_captured(), "{route}");
            if let Some((method, path)) = made {
                let c = tpx_route::classify(method, &path).unwrap();
                assert_eq!(c.route, route, "{method} {path}");
            }
        }
    }
}
