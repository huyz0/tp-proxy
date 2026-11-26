//! The transport to turbopuffer: HTTPS through `reqwest` and rustls, with
//! the platform's trust store, the stack the claim-check client already
//! links. Plain `http://` endpoints work too, for the mock. The key is set
//! as a sensitive header and never reaches an error message.

use std::time::Duration;

use bytes::Bytes;
use reqwest::header::{AUTHORIZATION, CONTENT_TYPE, HeaderValue, RETRY_AFTER};

use crate::transport::{REPLY_CAP, Reply, Request, Transport, TransportError};

/// How long one request may take, connection included.
pub const REQUEST_TIMEOUT: Duration = Duration::from_mins(2);

/// One client for every endpoint.
#[derive(Debug, Clone)]
pub struct HttpTransport {
    client: reqwest::Client,
}

impl HttpTransport {
    /// A client with [`REQUEST_TIMEOUT`].
    ///
    /// # Errors
    ///
    /// The TLS stack could not be set up.
    pub fn new() -> Result<Self, TransportError> {
        let client = reqwest::Client::builder()
            .timeout(REQUEST_TIMEOUT)
            .tcp_nodelay(true)
            .build()
            .map_err(|e| TransportError(format!("client: {e}")))?;
        Ok(Self { client })
    }
}

/// `Bearer <key>`, marked sensitive, built without a formatting macro.
fn bearer(req: &Request) -> Result<HeaderValue, TransportError> {
    let mut v = b"Bearer ".to_vec();
    v.extend_from_slice(req.api_key.expose().as_bytes());
    let mut h = HeaderValue::from_bytes(&v)
        .map_err(|_| TransportError("the API key cannot be sent as a header".into()))?;
    h.set_sensitive(true);
    Ok(h)
}

/// An error's text, without the URL reqwest would add.
fn cause(e: &reqwest::Error) -> String {
    let kind = if e.is_timeout() {
        "timed out"
    } else if e.is_connect() {
        "connect failed"
    } else if e.is_body() || e.is_decode() {
        "body failed"
    } else {
        "request failed"
    };
    kind.to_owned()
}

impl Transport for HttpTransport {
    async fn send(&self, req: &Request) -> Result<Reply, TransportError> {
        let method = reqwest::Method::from_bytes(req.method.as_bytes())
            .map_err(|_| TransportError("bad method".into()))?;
        let mut b = self
            .client
            .request(method, &req.url)
            .header(AUTHORIZATION, bearer(req)?)
            .body(req.body.clone());
        if let Some(ct) = &req.content_type {
            b = b.header(CONTENT_TYPE, ct);
        }
        let resp = b.send().await.map_err(|e| TransportError(cause(&e)))?;
        let status = resp.status().as_u16();
        let retry_after = resp
            .headers()
            .get(RETRY_AFTER)
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.trim().parse::<u64>().ok())
            .map(Duration::from_secs);
        let mut body = Vec::new();
        let mut resp = resp;
        while body.len() < REPLY_CAP {
            match resp.chunk().await {
                Ok(Some(c)) => body.extend_from_slice(&c),
                Ok(None) | Err(_) => break,
            }
        }
        body.truncate(REPLY_CAP);
        Ok(Reply {
            status,
            retry_after,
            body: Bytes::from(body),
        })
    }
}

#[cfg(test)]
#[path = "http_tests.rs"]
mod tests;
