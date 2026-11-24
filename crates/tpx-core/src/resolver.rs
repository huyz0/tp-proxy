//! The resolver contract as the filter sees it (ADR 0004). The gRPC client in
//! `tpx-resolver` (P05) and `FakeResolver` in `tpx-testkit` implement it.

use std::fmt;
use std::future::Future;
use std::time::Duration;

use crate::{Grant, InvalidId, LogicalNamespace, Route, SecretBytes, TenantId};

/// One request header. The value may be the client's bearer token, so it is a
/// secret and zeroized when dropped.
///
/// Headers are sent as Envoy holds them, pseudo-headers included: an HTTP/1
/// `Host` arrives as `:authority`, so a resolver that picks the tenant by
/// host names `:authority` in `key_headers`.
#[derive(Debug, Clone)]
pub struct Header {
    /// Lowercased header name.
    pub name: Box<str>,
    /// The raw value.
    pub value: SecretBytes,
}

/// What the filter asks the resolver.
#[derive(Debug, Clone)]
pub struct ResolveRequest {
    /// Every request header, names lowercased.
    pub headers: Vec<Header>,
    /// The namespace from the path; `None` for `List`.
    pub logical_namespace: Option<LogicalNamespace>,
    /// The classified route.
    pub route: Route,
    /// `x-request-id`, for correlation only.
    pub request_id: Option<String>,
}

/// The header names the resolver's answer depended on (ADR 0005), lowercased,
/// sorted and deduplicated. Never empty: an empty set would let one answer be
/// reused for every request.
///
/// A name is an HTTP token, or one of the pseudo-headers in
/// [`KeyHeaders::PSEUDO`], since Envoy presents `Host` as `:authority`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct KeyHeaders(Box<[Box<str>]>);

/// Why a `key_headers` list was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum KeyHeadersError {
    /// No names.
    #[error("key_headers is empty")]
    Empty,
    /// A name that is not an HTTP token.
    #[error("key_headers holds a name that is not an HTTP header name")]
    InvalidName,
}

/// RFC 9110 `tchar`.
const fn is_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

impl KeyHeaders {
    /// The pseudo-headers a resolver may depend on.
    pub const PSEUDO: [&'static str; 4] = [":authority", ":method", ":path", ":scheme"];

    /// Lowercase, sort and deduplicate `names`.
    ///
    /// # Errors
    ///
    /// [`KeyHeadersError`] if there are no names or one is not a header name.
    pub fn new<I, S>(names: I) -> Result<Self, KeyHeadersError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut out: Vec<Box<str>> = Vec::new();
        for n in names {
            let n = n.as_ref();
            let lower = n.to_ascii_lowercase();
            let token = !n.is_empty() && n.bytes().all(is_token_byte);
            if !token && !Self::PSEUDO.contains(&lower.as_str()) {
                return Err(KeyHeadersError::InvalidName);
            }
            out.push(lower.into_boxed_str());
        }
        if out.is_empty() {
            return Err(KeyHeadersError::Empty);
        }
        out.sort_unstable();
        out.dedup();
        Ok(Self(out.into_boxed_slice()))
    }

    /// The names, sorted.
    #[must_use]
    pub fn names(&self) -> &[Box<str>] {
        &self.0
    }
}

/// A SHA-256 over a request's key header values and namespace (computed in
/// P06). `Debug` shows only the first four bytes.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Fingerprint([u8; 32]);

impl Fingerprint {
    /// Wrap a digest.
    #[must_use]
    pub const fn from_bytes(b: [u8; 32]) -> Self {
        Self(b)
    }

    /// The digest.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Debug for Fingerprint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Fingerprint(")?;
        for byte in &self.0[..4] {
            write!(f, "{byte:02x}")?;
        }
        f.write_str("..)")
    }
}

/// A successful resolve.
#[derive(Debug, Clone)]
pub struct Resolved {
    /// The tenant.
    pub tenant: TenantId,
    /// The headers the answer depended on.
    pub key_headers: KeyHeaders,
    /// How long the fingerprint may map to this tenant.
    pub fingerprint_ttl: Duration,
    /// The grant for the requested namespace.
    pub grant: Grant,
}

/// Why the resolver said no. Every refusal is a 403 and is cached
/// negatively for a few seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// gRPC `UNAUTHENTICATED`.
    Unauthenticated,
    /// gRPC `PERMISSION_DENIED`.
    PermissionDenied,
    /// gRPC `NOT_FOUND`.
    NotFound,
    /// gRPC `INVALID_ARGUMENT`.
    InvalidArgument,
}

/// Why the resolver could not answer. A 503 unless a cached grant exists;
/// never cached.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unavailable {
    /// The per-call deadline passed.
    DeadlineExceeded,
    /// No connection to the resolver.
    NotConnected,
    /// Any other gRPC status, by number.
    Status(i32),
}

/// A resolver answer the proxy cannot use: a resolver bug, answered 502.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrantDefect {
    /// An identifier failed validation.
    Id(InvalidId),
    /// `key_headers` was empty or held a bad name.
    KeyHeaders(KeyHeadersError),
    /// A namespace route got a grant without a physical namespace.
    MissingPhysicalNamespace,
    /// `List` got a grant without a list prefix.
    MissingListPrefix,
    /// No upstream credential.
    MissingCredential,
    /// An `api_key` that is not UTF-8.
    ApiKeyNotUtf8,
    /// `kms` present with provider `UNSPECIFIED`.
    KmsProviderUnspecified,
    /// `kms` present with an empty key name.
    EmptyKmsKeyName,
    /// The physical namespace does not start with the list prefix.
    PhysicalOutsidePrefix,
}

/// Everything a resolve can fail with. No variant carries request data or a
/// resolver message, so an error is always safe to log.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ResolveError {
    /// The resolver refused.
    #[error("resolver refused the request ({0:?})")]
    Refused(Refusal),
    /// The resolver did not answer.
    #[error("resolver unavailable ({0:?})")]
    Unavailable(Unavailable),
    /// The resolver answered with something unusable.
    #[error("resolver returned an invalid grant ({0:?})")]
    InvalidGrant(GrantDefect),
}

impl ResolveError {
    /// The local reply for this failure.
    #[must_use]
    pub const fn code(&self) -> crate::ErrorCode {
        match self {
            Self::Refused(_) => crate::ErrorCode::TenantRefused,
            Self::Unavailable(_) => crate::ErrorCode::ResolverUnavailable,
            Self::InvalidGrant(_) => crate::ErrorCode::InvalidGrant,
        }
    }

    /// Only refusals are cached (negatively). Unavailability never is, and an
    /// invalid grant is retried so a fixed resolver takes effect at once.
    #[must_use]
    pub const fn is_cacheable(&self) -> bool {
        matches!(self, Self::Refused(_))
    }
}

/// Turns request headers into a tenant and a grant.
///
/// Implementations write `async fn resolve`. The returned future is `Send` so
/// the module can run it on its own runtime while the Envoy worker carries on
/// (ADR 0003).
///
/// Returning `impl Future` keeps a resolve free of a boxed future, at the cost
/// of object safety: the filter is generic over `R: Resolver` and holds it in
/// an `Arc<R>` to spawn, so swapping the sidecar client for an in-process
/// resolver (ADR 0004) is a type parameter, chosen at build time.
pub trait Resolver: Send + Sync {
    /// Resolve one request.
    fn resolve(
        &self,
        req: ResolveRequest,
    ) -> impl Future<Output = Result<Resolved, ResolveError>> + Send;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Credential, ErrorCode, IdKind, IdReason, Permissions, Region};

    #[test]
    fn key_headers_are_lowercased_sorted_and_deduplicated() {
        let k = KeyHeaders::new(["X-Tenant", "authorization", "x-tenant"]).unwrap();
        let names: Vec<&str> = k.names().iter().map(|n| &**n).collect();
        assert_eq!(names, ["authorization", "x-tenant"]);
        assert_eq!(
            KeyHeaders::new(Vec::<String>::new()),
            Err(KeyHeadersError::Empty)
        );
        for bad in [
            "",
            "x tenant",
            "x:tenant",
            "é",
            ":status",
            ":",
            "::authority",
        ] {
            assert_eq!(KeyHeaders::new([bad]), Err(KeyHeadersError::InvalidName));
        }
        let host = KeyHeaders::new([":Authority", "x-tenant"]).unwrap();
        assert_eq!(&*host.names()[0], ":authority");
        assert!(KeyHeaders::new(["!#$%&'*+-.^_`|~09az"]).is_ok());
    }

    #[test]
    fn fingerprint_debug_is_short() {
        let mut b = [0u8; 32];
        b[0] = 0xab;
        b[31] = 0xff;
        let f = Fingerprint::from_bytes(b);
        assert_eq!(format!("{f:?}"), "Fingerprint(ab000000..)");
        assert_eq!(f.as_bytes()[31], 0xff);
    }

    #[test]
    fn errors_map_to_codes_and_only_refusals_cache() {
        let refused = ResolveError::Refused(Refusal::PermissionDenied);
        let down = ResolveError::Unavailable(Unavailable::DeadlineExceeded);
        let bad = ResolveError::InvalidGrant(GrantDefect::KeyHeaders(KeyHeadersError::Empty));
        assert_eq!(refused.code(), ErrorCode::TenantRefused);
        assert_eq!(down.code(), ErrorCode::ResolverUnavailable);
        assert_eq!(bad.code(), ErrorCode::InvalidGrant);
        assert!(refused.is_cacheable());
        assert!(!down.is_cacheable() && !bad.is_cacheable());
        assert_eq!(
            refused.to_string(),
            "resolver refused the request (PermissionDenied)"
        );
        let id = ResolveError::InvalidGrant(GrantDefect::Id(InvalidId {
            kind: IdKind::PhysicalNamespace,
            reason: IdReason::InvalidByte,
        }));
        assert!(id.to_string().contains("PhysicalNamespace"));
        assert!(
            ResolveError::Unavailable(Unavailable::Status(13))
                .to_string()
                .contains("Status(13)")
        );
    }

    struct Fixed;

    impl Resolver for Fixed {
        async fn resolve(&self, req: ResolveRequest) -> Result<Resolved, ResolveError> {
            if req.route == Route::Recall {
                return Err(ResolveError::Refused(Refusal::NotFound));
            }
            Ok(Resolved {
                tenant: TenantId::parse("acme").unwrap(),
                key_headers: KeyHeaders::new(["x-tenant"]).unwrap(),
                fingerprint_ttl: Duration::from_secs(30),
                grant: Grant {
                    physical_namespace: None,
                    list_prefix: None,
                    region: Region::parse("local").unwrap(),
                    upstream: Credential::SecretRef("k".to_owned()),
                    kms: None,
                    permissions: Permissions::default(),
                    ttl: Duration::from_mins(1),
                },
            })
        }
    }

    fn block_on<F: Future>(f: F) -> F::Output {
        use std::pin::pin;
        use std::task::{Context, Poll, Waker};
        let mut f = pin!(f);
        let mut cx = Context::from_waker(Waker::noop());
        loop {
            if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
                return v;
            }
        }
    }

    fn assert_send<T: Send>(t: T) -> T {
        t
    }

    #[test]
    fn async_fn_implements_the_trait_and_the_future_is_send() {
        let req = |route| ResolveRequest {
            headers: vec![Header {
                name: "x-tenant".into(),
                value: SecretBytes::from(&b"acme"[..]),
            }],
            logical_namespace: None,
            route,
            request_id: Some("r1".to_owned()),
        };
        let ok = block_on(assert_send(Fixed.resolve(req(Route::List)))).unwrap();
        assert_eq!(ok.tenant.as_str(), "acme");
        let dbg = format!("{:?}", req(Route::List));
        assert!(!dbg.contains("acme"), "{dbg}");
        assert_eq!(
            block_on(Fixed.resolve(req(Route::Recall))).unwrap_err(),
            ResolveError::Refused(Refusal::NotFound)
        );
    }
}
