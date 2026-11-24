//! turbopuffer's error body, `{"status":"error","error":"..."}`.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::json;

/// An error answer. The message is what turbopuffer would say; the mock's own
/// refusals start with a code (`spec_violation`, `mock_unsupported`) so a test
/// can tell a mock limitation from a turbopuffer rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiError {
    /// The HTTP status.
    pub status: StatusCode,
    /// The `error` string.
    pub message: String,
}

impl ApiError {
    /// An error with `status` and `message`.
    pub fn new(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }

    /// 400 with `message`.
    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, message)
    }

    /// 400 `spec_violation: <detail>`: the request breaks `openapi.yml`.
    #[must_use]
    pub fn spec_violation(detail: &str) -> Self {
        Self::bad_request(format!("spec_violation: {detail}"))
    }

    /// 400 `mock_unsupported: <what>`: valid for turbopuffer, not modelled here.
    #[must_use]
    pub fn unsupported(what: &str) -> Self {
        Self::bad_request(format!("mock_unsupported: {what}"))
    }

    /// 404 for a namespace that does not exist.
    #[must_use]
    pub fn no_namespace(ns: &str) -> Self {
        Self::new(
            StatusCode::NOT_FOUND,
            format!("namespace '{ns}' was not found"),
        )
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let body = json!({"status": "error", "error": self.message});
        (self.status, axum::Json(body)).into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constructors_set_status_and_prefix() {
        assert!(
            ApiError::spec_violation("x")
                .message
                .starts_with("spec_violation: ")
        );
        assert!(
            ApiError::unsupported("y")
                .message
                .starts_with("mock_unsupported: ")
        );
        assert_eq!(ApiError::no_namespace("n").status, StatusCode::NOT_FOUND);
        let r = ApiError::bad_request("z").into_response();
        assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    }
}
