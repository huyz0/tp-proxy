//! [`TpufClient`]: a thin client for the turbopuffer API, pointed at the
//! proxy, minifugu or the mock, plus the mock's `/_mock/*` routes. It returns
//! every answer, error statuses included, because tests assert on them.
//!
//! Requests go through a [`Transport`]: [`Http`] for the Docker tiers, or a
//! test's own, such as an in-process router.

use std::fmt::Debug;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

/// One answer.
#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    /// HTTP status.
    pub status: u16,
    /// Headers, names lowercase.
    pub headers: Vec<(String, String)>,
    /// The body as JSON, the text as a JSON string when it is not JSON, or
    /// `null` when empty.
    pub body: Value,
}

impl Reply {
    /// Build a reply from its parts.
    #[must_use]
    pub fn from_parts(status: u16, headers: Vec<(String, String)>, body: &[u8]) -> Self {
        let body = if body.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(body)
                .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(body).into_owned()))
        };
        Self {
            status,
            headers,
            body,
        }
    }

    /// The first value of header `name`, case-insensitively.
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// The body of a 2xx answer.
    ///
    /// # Errors
    ///
    /// Any other status, with the body.
    pub fn ok(self) -> Result<Value, String> {
        if (200..300).contains(&self.status) {
            Ok(self.body)
        } else {
            Err(format!("status {}: {}", self.status, self.body))
        }
    }
}

/// One request, as the client hands it to a [`Transport`]. Its `Debug`
/// redacts the bearer key, so an assertion message never prints it.
#[derive(Clone, PartialEq)]
pub struct Request {
    /// The method, uppercase.
    pub method: String,
    /// The full URL.
    pub url: String,
    /// The bearer key, if the client has one.
    pub bearer: Option<String>,
    /// The JSON body, if any.
    pub body: Option<Value>,
}

/// The future a [`Transport`] returns.
pub type Pending<'a> = Pin<Box<dyn Future<Output = Result<Reply, String>> + Send + 'a>>;

/// What carries a [`Request`].
pub trait Transport: Debug + Send + Sync {
    /// Send `req`. An error status is an `Ok` reply; `Err` is for a request
    /// that did not complete (refused, reset, timed out).
    fn call(&self, req: Request) -> Pending<'_>;
}

/// HTTP over reqwest, without TLS. Covered by the Docker tiers.
#[derive(Debug, Clone)]
pub struct Http(reqwest::Client);

impl Http {
    /// A transport with a 30 second timeout.
    ///
    /// # Errors
    ///
    /// The HTTP client cannot be built.
    pub fn new() -> Result<Self, String> {
        reqwest::Client::builder()
            .timeout(Duration::from_secs(30))
            .build()
            .map(Self)
            .map_err(|e| e.to_string())
    }
}

impl Transport for Http {
    fn call(&self, req: Request) -> Pending<'_> {
        Box::pin(async move {
            let method =
                reqwest::Method::from_bytes(req.method.as_bytes()).map_err(|e| e.to_string())?;
            let mut r = self.0.request(method, &req.url);
            if let Some(k) = &req.bearer {
                r = r.bearer_auth(k);
            }
            if let Some(b) = &req.body {
                r = r.json(b);
            }
            let resp = r.send().await.map_err(|e| format!("{}: {e}", req.url))?;
            let status = resp.status().as_u16();
            let headers = resp
                .headers()
                .iter()
                .map(|(k, v)| {
                    let v = String::from_utf8_lossy(v.as_bytes()).into_owned();
                    (k.as_str().to_owned(), v)
                })
                .collect();
            let bytes = resp
                .bytes()
                .await
                .map_err(|e| format!("{}: {e}", req.url))?;
            Ok(Reply::from_parts(status, headers, &bytes))
        })
    }
}

impl std::fmt::Debug for Request {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Request")
            .field("method", &self.method)
            .field("url", &self.url)
            .field("bearer", &self.bearer.as_ref().map(|_| "[redacted]"))
            .field("body", &self.body)
            .finish()
    }
}

/// A turbopuffer client. Its `Debug` redacts the key.
#[derive(Clone)]
pub struct TpufClient {
    base: String,
    api_key: Option<String>,
    transport: Arc<dyn Transport>,
}

impl std::fmt::Debug for TpufClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TpufClient")
            .field("base", &self.base)
            .field("api_key", &self.api_key.as_ref().map(|_| "[redacted]"))
            .finish_non_exhaustive()
    }
}

/// `s` percent-encoded for a query value: everything but RFC 3986's
/// unreserved characters.
#[must_use]
pub fn query_value(s: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
            out.push(char::from(b));
        } else {
            let _ = write!(out, "%{b:02X}");
        }
    }
    out
}

impl TpufClient {
    /// An HTTP client for `base` (for example `http://127.0.0.1:32768`)
    /// sending `Authorization: Bearer <api_key>`.
    ///
    /// # Errors
    ///
    /// The HTTP client cannot be built.
    pub fn new(base: &str, api_key: &str) -> Result<Self, String> {
        Ok(Self::with_transport(
            base,
            Some(api_key),
            Arc::new(Http::new()?),
        ))
    }

    /// An HTTP client that sends no `Authorization` header.
    ///
    /// # Errors
    ///
    /// The HTTP client cannot be built.
    pub fn without_key(base: &str) -> Result<Self, String> {
        Ok(Self::with_transport(base, None, Arc::new(Http::new()?)))
    }

    /// A client over any transport.
    #[must_use]
    pub fn with_transport(
        base: &str,
        api_key: Option<&str>,
        transport: Arc<dyn Transport>,
    ) -> Self {
        Self {
            base: base.trim_end_matches('/').to_owned(),
            api_key: api_key.map(str::to_owned),
            transport,
        }
    }

    /// The full URL for `path`, which starts with `/`.
    #[must_use]
    pub fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    /// Send any request. `body` goes as JSON.
    ///
    /// # Errors
    ///
    /// The request did not complete. An error status is an `Ok` reply.
    pub async fn send(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Reply, String> {
        let req = Request {
            method: method.to_ascii_uppercase(),
            url: self.url(path),
            bearer: self.api_key.clone(),
            body: body.cloned(),
        };
        self.transport.call(req).await
    }

    /// `POST /v2/namespaces/{ns}`.
    ///
    /// # Errors
    ///
    /// As [`TpufClient::send`].
    pub async fn write(&self, ns: &str, body: &Value) -> Result<Reply, String> {
        self.send("POST", &format!("/v2/namespaces/{ns}"), Some(body))
            .await
    }

    /// `POST /v2/namespaces/{ns}/query`.
    ///
    /// # Errors
    ///
    /// As [`TpufClient::send`].
    pub async fn query(&self, ns: &str, body: &Value) -> Result<Reply, String> {
        self.send("POST", &format!("/v2/namespaces/{ns}/query"), Some(body))
            .await
    }

    /// `GET /v2/namespaces/{ns}/metadata`.
    ///
    /// # Errors
    ///
    /// As [`TpufClient::send`].
    pub async fn metadata(&self, ns: &str) -> Result<Reply, String> {
        self.send("GET", &format!("/v2/namespaces/{ns}/metadata"), None)
            .await
    }

    /// `DELETE /v2/namespaces/{ns}`.
    ///
    /// # Errors
    ///
    /// As [`TpufClient::send`].
    pub async fn delete_namespace(&self, ns: &str) -> Result<Reply, String> {
        self.send("DELETE", &format!("/v2/namespaces/{ns}"), None)
            .await
    }

    /// `GET /v1/namespaces`, optionally with `prefix`.
    ///
    /// # Errors
    ///
    /// As [`TpufClient::send`].
    pub async fn list(&self, prefix: Option<&str>) -> Result<Reply, String> {
        let path = prefix.map_or_else(
            || "/v1/namespaces".to_owned(),
            |p| format!("/v1/namespaces?prefix={}", query_value(p)),
        );
        self.send("GET", &path, None).await
    }

    /// The mock's recording: every request it received, oldest first.
    ///
    /// # Errors
    ///
    /// Not the mock, or not reachable.
    pub async fn mock_requests(&self) -> Result<Vec<Value>, String> {
        let body = self.send("GET", "/_mock/requests", None).await?.ok()?;
        Ok(body["requests"].as_array().cloned().unwrap_or_default())
    }

    /// Forget the mock's recording and every namespace in it.
    ///
    /// # Errors
    ///
    /// Not the mock, or not reachable.
    pub async fn mock_reset(&self) -> Result<(), String> {
        self.send("DELETE", "/_mock/requests", None)
            .await?
            .ok()
            .map(drop)
    }
}

#[cfg(test)]
#[path = "client_tests.rs"]
mod tests;
