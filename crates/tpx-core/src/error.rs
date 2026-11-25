//! Client-visible failure codes: the error mapping table in
//! `docs/product/architecture.md`, one variant per row. There is no generic
//! "internal error"; every local reply is one of these.

use std::fmt;

/// A local reply the proxy sends instead of forwarding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorCode {
    /// 404: unknown route or method.
    RouteNotSupported,
    /// 403: the resolver refused the request.
    TenantRefused,
    /// 503: the resolver is unavailable and no grant is cached.
    ResolverUnavailable,
    /// 403: the grant lacks the permission this route needs.
    OperationNotPermitted,
    /// 400: the client sent `encryption`, which the proxy owns.
    EncryptionIsManaged,
    /// 403: a copy or branch source outside the tenant.
    SourceNotPermitted,
    /// 415: a compressed body on a write route.
    CompressedBodyNotSupported,
    /// 400: the body is not a JSON object.
    InvalidBody,
    /// 502: the resolver returned a grant the proxy cannot use.
    InvalidGrant,
    /// 502: a list or metadata response the proxy must map back to logical
    /// names could not be read, so it is not forwarded (ADR 0023).
    UpstreamResponseInvalid,
    /// 503: a captured write the capture bridge could not take in time, so
    /// it was not forwarded (ADR 0031).
    CaptureUnavailable,
}

impl ErrorCode {
    /// Every code, in table order.
    pub const ALL: [Self; 11] = [
        Self::RouteNotSupported,
        Self::TenantRefused,
        Self::ResolverUnavailable,
        Self::OperationNotPermitted,
        Self::EncryptionIsManaged,
        Self::SourceNotPermitted,
        Self::CompressedBodyNotSupported,
        Self::InvalidBody,
        Self::InvalidGrant,
        Self::UpstreamResponseInvalid,
        Self::CaptureUnavailable,
    ];

    /// The HTTP status.
    #[must_use]
    pub const fn status(self) -> u16 {
        match self {
            Self::RouteNotSupported => 404,
            Self::TenantRefused | Self::OperationNotPermitted | Self::SourceNotPermitted => 403,
            Self::ResolverUnavailable | Self::CaptureUnavailable => 503,
            Self::EncryptionIsManaged | Self::InvalidBody => 400,
            Self::CompressedBodyNotSupported => 415,
            Self::InvalidGrant | Self::UpstreamResponseInvalid => 502,
        }
    }

    /// The code clients match on, the part before the colon in the error text.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RouteNotSupported => "route_not_supported",
            Self::TenantRefused => "tenant_refused",
            Self::ResolverUnavailable => "resolver_unavailable",
            Self::OperationNotPermitted => "operation_not_permitted",
            Self::EncryptionIsManaged => "encryption_is_managed",
            Self::SourceNotPermitted => "source_not_permitted",
            Self::CompressedBodyNotSupported => "compressed_body_not_supported",
            Self::InvalidBody => "invalid_body",
            Self::InvalidGrant => "invalid_grant",
            Self::UpstreamResponseInvalid => "upstream_response_invalid",
            Self::CaptureUnavailable => "capture_unavailable",
        }
    }

    /// A fixed human message. Never carries request data, so a reply cannot
    /// echo a tenant, a namespace or a secret.
    #[must_use]
    pub const fn message(self) -> &'static str {
        match self {
            Self::RouteNotSupported => "this method and path are not supported by the proxy",
            Self::TenantRefused => "the request was not authorized for any tenant",
            Self::ResolverUnavailable => "tenant resolution is unavailable, retry later",
            Self::OperationNotPermitted => "this operation is not permitted for the tenant",
            Self::EncryptionIsManaged => "encryption is set by the proxy and cannot be sent",
            Self::SourceNotPermitted => "the source namespace is not permitted for the tenant",
            Self::CompressedBodyNotSupported => {
                "compressed request bodies are not supported on write routes"
            }
            Self::InvalidBody => "the request body must be a JSON object",
            Self::InvalidGrant => "the tenant resolver returned an unusable grant",
            Self::UpstreamResponseInvalid => {
                "the upstream response could not be mapped to the tenant's names"
            }
            Self::CaptureUnavailable => "the write could not be captured, retry later",
        }
    }
}

impl fmt::Display for ErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_error_mapping_table() {
        let table: Vec<_> = ErrorCode::ALL
            .iter()
            .map(|c| (c.status(), c.as_str()))
            .collect();
        assert_eq!(
            table,
            [
                (404, "route_not_supported"),
                (403, "tenant_refused"),
                (503, "resolver_unavailable"),
                (403, "operation_not_permitted"),
                (400, "encryption_is_managed"),
                (403, "source_not_permitted"),
                (415, "compressed_body_not_supported"),
                (400, "invalid_body"),
                (502, "invalid_grant"),
                (502, "upstream_response_invalid"),
                (503, "capture_unavailable"),
            ]
        );
        assert_eq!(
            ErrorCode::ResolverUnavailable.message(),
            "tenant resolution is unavailable, retry later"
        );
        let mut seen = std::collections::BTreeSet::new();
        for c in ErrorCode::ALL {
            assert!(seen.insert(c.message()), "{c} shares its message");
            assert!(!c.message().is_empty());
            assert!(!c.message().contains('"') && !c.message().contains('\\'));
            assert_eq!(c.to_string(), c.as_str());
        }
    }
}
