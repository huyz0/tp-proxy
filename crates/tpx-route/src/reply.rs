//! Local replies in turbopuffer's error shape,
//! `{"status":"error","error":"<code>: <message>"}`. Every body is a
//! `&'static str`, so sending one allocates nothing.

use tpx_core::ErrorCode;

/// The content type of every local reply.
pub const CONTENT_TYPE: &str = "application/json";

/// A reply the proxy sends instead of forwarding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LocalReply {
    /// The HTTP status.
    pub status: u16,
    /// Always [`CONTENT_TYPE`].
    pub content_type: &'static str,
    /// The JSON body.
    pub body: &'static str,
    /// `Retry-After`, in seconds: set on every 503, which a client may
    /// retry (L12 of the review), and on nothing else.
    pub retry_after: Option<&'static str>,
}

/// The `Retry-After` of a 503: the resolver or the bridge is briefly
/// unavailable, and a second is the shortest wait the header can say.
pub const RETRY_AFTER_SECS: &str = "1";

macro_rules! body {
    ($code:literal, $message:literal) => {
        concat!(
            r#"{"status":"error","error":""#,
            $code,
            ": ",
            $message,
            r#""}"#
        )
    };
}

/// The local reply for `code`.
#[must_use]
pub const fn local_reply(code: ErrorCode) -> LocalReply {
    // The literals repeat `ErrorCode::as_str` and `message` so the bodies are
    // compile-time constants; a test holds the two in step.
    let body = match code {
        ErrorCode::RouteNotSupported => body!(
            "route_not_supported",
            "this method and path are not supported by the proxy"
        ),
        ErrorCode::TenantRefused => body!(
            "tenant_refused",
            "the request was not authorized for any tenant"
        ),
        ErrorCode::ResolverUnavailable => body!(
            "resolver_unavailable",
            "tenant resolution is unavailable, retry later"
        ),
        ErrorCode::OperationNotPermitted => body!(
            "operation_not_permitted",
            "this operation is not permitted for the tenant"
        ),
        ErrorCode::EncryptionIsManaged => body!(
            "encryption_is_managed",
            "encryption is set by the proxy and cannot be sent"
        ),
        ErrorCode::SourceNotPermitted => body!(
            "source_not_permitted",
            "the source namespace is not permitted for the tenant"
        ),
        ErrorCode::CompressedBodyNotSupported => body!(
            "compressed_body_not_supported",
            "compressed request bodies are not supported on write routes"
        ),
        ErrorCode::InvalidBody => body!("invalid_body", "the request body must be a JSON object"),
        ErrorCode::InvalidGrant => body!(
            "invalid_grant",
            "the tenant resolver returned an unusable grant"
        ),
        ErrorCode::UpstreamResponseInvalid => body!(
            "upstream_response_invalid",
            "the upstream response could not be mapped to the tenant's names"
        ),
        ErrorCode::CaptureUnavailable => body!(
            "capture_unavailable",
            "the write could not be captured, retry later"
        ),
    };
    let status = code.status();
    LocalReply {
        status,
        content_type: CONTENT_TYPE,
        body,
        retry_after: if status == 503 {
            Some(RETRY_AFTER_SECS)
        } else {
            None
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    /// P18-AC3: every 503 tells the client when to retry; nothing else
    /// carries the header.
    #[test]
    fn p18_ac3_every_503_carries_retry_after() {
        for code in ErrorCode::ALL {
            let r = local_reply(code);
            let expected = (r.status == 503).then_some(RETRY_AFTER_SECS);
            assert_eq!(r.retry_after, expected, "{code:?}");
        }
        assert!(
            local_reply(ErrorCode::CaptureUnavailable)
                .retry_after
                .is_some()
        );
        assert!(
            local_reply(ErrorCode::ResolverUnavailable)
                .retry_after
                .is_some()
        );
    }

    #[test]
    fn every_code_has_a_turbopuffer_shaped_body() {
        for code in ErrorCode::ALL {
            let r = local_reply(code);
            assert_eq!(r.status, code.status());
            assert_eq!(r.content_type, "application/json");
            let v: Value = serde_json::from_str(r.body).unwrap();
            assert_eq!(v["status"], "error");
            assert_eq!(
                v["error"].as_str().unwrap(),
                format!("{}: {}", code.as_str(), code.message())
            );
            assert_eq!(v.as_object().unwrap().len(), 2);
        }
    }

    #[test]
    fn unknown_route_is_a_404() {
        let r = local_reply(ErrorCode::RouteNotSupported);
        assert_eq!(r.status, 404);
        assert!(r.body.contains("route_not_supported: "));
    }
}
