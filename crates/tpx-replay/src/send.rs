//! Sending a record to the proxy: the request a route makes, the transport
//! seam, and retry with exponential backoff on the answers that mean "not
//! now" (429, 502, 503, 504) or a failed connection.

use std::future::Future;
use std::time::Duration;

use bytes::Bytes;
use tpx_core::{LogicalNamespace, Route};

use crate::config::Retry;

/// One request to the proxy. The transport adds the target's identity
/// headers.
#[derive(Clone, PartialEq, Eq)]
pub struct Request {
    /// The HTTP method.
    pub method: &'static str,
    /// The path, naming the target logical namespace.
    pub path: String,
    /// The record's content type.
    pub content_type: Option<String>,
    /// The body.
    pub body: Bytes,
}

impl std::fmt::Debug for Request {
    // The body is tenant data: its length only.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Request")
            .field("method", &self.method)
            .field("path", &self.path)
            .field("len", &self.body.len())
            .finish_non_exhaustive()
    }
}

/// What the proxy answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    /// The status.
    pub status: u16,
    /// `retry-after`, in seconds, when it had one.
    pub retry_after: Option<Duration>,
    /// The body, up to [`REPLY_CAP`] bytes.
    pub body: Bytes,
}

/// The most of a reply body kept: enough for an error message or the
/// `rows_*` counts, never a whole query result.
pub const REPLY_CAP: usize = 64 * 1024;

/// The request failed before any answer.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("transport: {0}")]
pub struct TransportError(pub String);

/// Where requests go.
pub trait Transport: Send + Sync {
    /// Send `req` once.
    fn send(&self, req: &Request) -> impl Future<Output = Result<Reply, TransportError>> + Send;
}

/// The method and path that replay `route` into `target`.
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

/// The end of a send and its retries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Sent {
    /// An answer that is not retried, 2xx or not.
    Answered {
        /// The last reply.
        reply: Reply,
        /// Sends made.
        attempts: u32,
    },
    /// Every attempt was retried and none is left.
    Exhausted {
        /// The last status, if any attempt got one.
        status: Option<u16>,
        /// Sends made.
        attempts: u32,
    },
}

/// Send `req`, retrying per `retry`.
pub async fn send_with_retry<T: Transport>(t: &T, req: &Request, retry: &Retry) -> Sent {
    let mut attempts = 0;
    loop {
        attempts += 1;
        let (status, after) = match t.send(req).await {
            Ok(reply) if !retried(reply.status) => return Sent::Answered { reply, attempts },
            Ok(reply) => (Some(reply.status), reply.retry_after),
            Err(_) => (None, None),
        };
        if attempts >= retry.max_attempts {
            return Sent::Exhausted { status, attempts };
        }
        tokio::time::sleep(backoff(retry, attempts, after)).await;
    }
}

#[cfg(test)]
#[path = "send_tests.rs"]
mod tests;
