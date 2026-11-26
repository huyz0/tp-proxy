//! Sending a record to the proxy: the request a route makes, the transport
//! seam, and retry with exponential backoff on the answers that mean "not
//! now" (429, 502, 503, 504) or a failed connection.

use std::future::Future;
use std::time::Duration;

use bytes::Bytes;

pub use tpx_apply::retry::{RETRY_AFTER_CAP, Retry, backoff, retried, route_request};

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
