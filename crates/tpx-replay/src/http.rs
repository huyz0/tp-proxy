//! The HTTP/1.1 transport to a tp-proxy listener. It sends the target's
//! identity headers and nothing else of its own; header values are never
//! logged or put in an error.

use std::time::Duration;

use bytes::Bytes;
use http_body_util::{BodyExt as _, Full};
use hyper::Uri;
use hyper::header::{CONTENT_TYPE, HOST, HeaderName, HeaderValue, RETRY_AFTER};
use hyper_util::client::legacy::Client;
use hyper_util::client::legacy::connect::HttpConnector;
use hyper_util::rt::TokioExecutor;

use crate::config::Target;
use crate::send::{REPLY_CAP, Reply, Request, Transport, TransportError};

/// How long one request may take, connection included.
pub const REQUEST_TIMEOUT: Duration = Duration::from_mins(1);

/// Sends to the proxy at `host:port`.
pub struct HttpTransport {
    client: Client<HttpConnector, Full<Bytes>>,
    authority: String,
    headers: Vec<(HeaderName, HeaderValue)>,
}

impl std::fmt::Debug for HttpTransport {
    // Header values can be client tokens: names only.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpTransport")
            .field("authority", &self.authority)
            .field(
                "headers",
                &self.headers.iter().map(|(n, _)| n).collect::<Vec<_>>(),
            )
            .finish_non_exhaustive()
    }
}

impl HttpTransport {
    /// A transport to `authority` (`host:port`) presenting `target`.
    ///
    /// # Errors
    ///
    /// A header name or value HTTP cannot carry; the message names the
    /// header, never its value.
    pub fn new(authority: &str, target: &Target) -> Result<Self, TransportError> {
        let mut headers = Vec::new();
        let plain = target.headers.iter().map(|(n, v)| (n, v.as_str()));
        let secret = target.secret_headers.iter().map(|(n, v)| (n, v.expose()));
        for (name, value) in plain.chain(secret) {
            let bad = || TransportError(format!("header {name} cannot be sent"));
            let n = HeaderName::from_bytes(name.as_bytes()).map_err(|_| bad())?;
            let mut v = HeaderValue::from_str(value).map_err(|_| bad())?;
            v.set_sensitive(true);
            headers.push((n, v));
        }
        let mut connector = HttpConnector::new();
        connector.set_nodelay(true);
        connector.set_connect_timeout(Some(REQUEST_TIMEOUT));
        Ok(Self {
            client: Client::builder(TokioExecutor::new()).build(connector),
            authority: authority.to_owned(),
            headers,
        })
    }

    fn request(&self, req: &Request) -> Result<hyper::Request<Full<Bytes>>, TransportError> {
        let uri: Uri = format!("http://{}{}", self.authority, req.path)
            .parse()
            .map_err(|e| TransportError(format!("uri: {e}")))?;
        let mut b = hyper::Request::builder()
            .method(req.method)
            .uri(uri)
            .header(HOST, &self.authority);
        if let Some(ct) = &req.content_type {
            b = b.header(CONTENT_TYPE, ct);
        }
        for (n, v) in &self.headers {
            b = b.header(n, v);
        }
        b.body(Full::new(req.body.clone()))
            .map_err(|e| TransportError(format!("request: {e}")))
    }
}

fn retry_after(h: &hyper::HeaderMap) -> Option<Duration> {
    h.get(RETRY_AFTER)?
        .to_str()
        .ok()?
        .trim()
        .parse::<u64>()
        .ok()
        .map(Duration::from_secs)
}

impl Transport for HttpTransport {
    async fn send(&self, req: &Request) -> Result<Reply, TransportError> {
        let request = self.request(req)?;
        let call = async {
            let resp = self
                .client
                .request(request)
                .await
                .map_err(|e| TransportError(e.to_string()))?;
            let status = resp.status().as_u16();
            let retry_after = retry_after(resp.headers());
            // Only the head of the body matters: an error message or the
            // `rows_*` counts. A longer body is cut, not refused.
            let mut body = Vec::new();
            let mut stream = resp.into_body();
            while let Some(frame) = stream.frame().await {
                let frame = frame.map_err(|e| TransportError(e.to_string()))?;
                if let Some(d) = frame.data_ref() {
                    let room = REPLY_CAP.saturating_sub(body.len());
                    body.extend_from_slice(&d[..d.len().min(room)]);
                }
            }
            Ok(Reply {
                status,
                retry_after,
                body: body.into(),
            })
        };
        tokio::time::timeout(REQUEST_TIMEOUT, call)
            .await
            .map_err(|_| TransportError("timed out".into()))?
    }
}

#[cfg(test)]
#[path = "http_tests.rs"]
pub(crate) mod tests;
