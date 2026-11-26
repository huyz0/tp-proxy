//! Sending a request to turbopuffer: the request, the answer, and the seam
//! tier 1 tests drive with the mock's router.

use std::fmt;
use std::future::Future;
use std::time::Duration;

use bytes::Bytes;
use tpx_core::SecretString;

/// One request to turbopuffer.
#[derive(Clone)]
pub struct Request {
    /// The HTTP method.
    pub method: &'static str,
    /// The endpoint and path, the physical namespace in it.
    pub url: String,
    /// The API key, sent as `Authorization: Bearer <key>`.
    pub api_key: SecretString,
    /// The record's content type.
    pub content_type: Option<String>,
    /// The body.
    pub body: Bytes,
}

impl fmt::Debug for Request {
    // The key is a credential and the body tenant data, and may hold the
    // key name: neither is shown.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Request")
            .field("method", &self.method)
            .field("url", &self.url)
            .field("len", &self.body.len())
            .finish_non_exhaustive()
    }
}

/// What turbopuffer answered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    /// The status.
    pub status: u16,
    /// `retry-after`, in seconds, when it had one.
    pub retry_after: Option<Duration>,
    /// The body, up to [`REPLY_CAP`] bytes.
    pub body: Bytes,
}

/// The most of a reply body kept: enough for an error message.
pub const REPLY_CAP: usize = 64 * 1024;

/// The request failed before any answer. The message never holds a
/// header value.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("transport: {0}")]
pub struct TransportError(pub String);

/// Where requests go.
pub trait Transport: Send + Sync {
    /// Send `req` once.
    fn send(&self, req: &Request) -> impl Future<Output = Result<Reply, TransportError>> + Send;
}
