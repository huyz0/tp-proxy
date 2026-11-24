//! The recording behind `GET /_mock/requests`: every turbopuffer request the
//! mock received, with its headers, so a test asserts exactly what reached
//! "turbopuffer" (the client credential gone, the upstream one present, the
//! injected encryption object).

use axum::http::request::Parts;
use serde_json::{Value, json};

/// Bodies up to this size are recorded as JSON; larger ones only by length,
/// so a 256 MiB write does not make the recording 256 MiB.
pub const RECORD_JSON_CAP: usize = 8 << 20;

/// Bodies up to this size are also recorded as their exact text, for tests
/// that need the bytes as forwarded.
pub const RECORD_TEXT_CAP: usize = 64 << 10;

/// One recorded request.
#[derive(Debug, Clone, PartialEq)]
pub struct Recorded {
    /// The method.
    pub method: String,
    /// The path, without the query string.
    pub path: String,
    /// The raw query string, if any.
    pub query: Option<String>,
    /// Every header in arrival order, names lowercase, values lossy UTF-8.
    pub headers: Vec<(String, String)>,
    /// The body: JSON when it parses, the text otherwise, `null` when empty
    /// or over [`RECORD_JSON_CAP`].
    pub body: Value,
    /// The body's length in bytes.
    pub body_len: usize,
    /// The body exactly, when it is UTF-8 and at most [`RECORD_TEXT_CAP`].
    pub body_text: Option<String>,
    /// The status the mock answered with.
    pub status: u16,
    /// The OpenAPI violation, when the request broke the spec.
    pub violation: Option<String>,
}

impl Recorded {
    /// Record a request from its parts and body bytes.
    pub fn new(parts: &Parts, body: &[u8]) -> Self {
        let headers = parts
            .headers
            .iter()
            .map(|(k, v)| {
                (
                    k.as_str().to_owned(),
                    String::from_utf8_lossy(v.as_bytes()).into_owned(),
                )
            })
            .collect();
        let body_len = body.len();
        let body_text = (body_len <= RECORD_TEXT_CAP)
            .then(|| std::str::from_utf8(body).ok().map(str::to_owned))
            .flatten();
        let body = if body.is_empty() || body_len > RECORD_JSON_CAP {
            Value::Null
        } else {
            serde_json::from_slice(body)
                .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(body).into_owned()))
        };
        Self {
            method: parts.method.as_str().to_owned(),
            path: parts.uri.path().to_owned(),
            query: parts.uri.query().map(str::to_owned),
            headers,
            body,
            body_len,
            body_text,
            status: 0,
            violation: None,
        }
    }

    /// The JSON shape `GET /_mock/requests` returns.
    #[must_use]
    pub fn to_value(&self) -> Value {
        let headers: Vec<Value> = self.headers.iter().map(|(k, v)| json!([k, v])).collect();
        json!({
            "method": self.method,
            "path": self.path,
            "query": self.query,
            "headers": headers,
            "body": self.body,
            "body_len": self.body_len,
            "body_text": self.body_text,
            "status": self.status,
            "violation": self.violation,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Request;

    fn parts(uri: &str) -> Parts {
        Request::post(uri)
            .header("authorization", "Bearer t")
            .header("x-a", "1")
            .body(())
            .unwrap()
            .into_parts()
            .0
    }

    #[test]
    fn records_headers_in_order_and_bodies_by_kind() {
        let r = Recorded::new(&parts("/v2/namespaces/a?x=1"), br#"{"k":1}"#);
        assert_eq!(r.path, "/v2/namespaces/a");
        assert_eq!(r.query.as_deref(), Some("x=1"));
        assert_eq!(r.headers[0], ("authorization".into(), "Bearer t".into()));
        assert_eq!(r.body, json!({"k": 1}));
        assert_eq!(Recorded::new(&parts("/"), b"nope").body, json!("nope"));
        let empty = Recorded::new(&parts("/"), b"");
        assert_eq!(empty.body, Value::Null);
        let v = empty.to_value();
        assert_eq!(v["headers"][1], json!(["x-a", "1"]));
        assert_eq!(v["query"], Value::Null);
    }

    #[test]
    fn bodies_are_kept_exactly_when_small_and_by_length_when_large() {
        let r = Recorded::new(&parts("/"), br#"{"k": 1 }"#);
        assert_eq!(r.body_text.as_deref(), Some(r#"{"k": 1 }"#));
        assert_eq!(r.body_len, 9);
        let big = vec![b' '; RECORD_JSON_CAP + 1];
        let r = Recorded::new(&parts("/"), &big);
        assert_eq!((r.body.clone(), r.body_text.clone()), (Value::Null, None));
        assert_eq!(r.to_value()["body_len"], json!(RECORD_JSON_CAP + 1));
        let r = Recorded::new(&parts("/"), &[0xff]);
        assert_eq!(r.body_text, None, "not UTF-8");
    }
}
