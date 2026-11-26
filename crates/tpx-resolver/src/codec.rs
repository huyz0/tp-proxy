//! Between the generated proto messages and the `tpx-core` types.
//!
//! Decoding is where a resolver answer is validated, once, so everything past
//! it holds a grant that is valid by construction. Every rejection is an
//! `InvalidGrant` carrying a [`GrantDefect`], never resolver data, so the error
//! is always safe to log.

use bytes::Bytes;
use tpx_core::{
    Credential, Grant, GrantDefect, Header, KeyHeaders, Kms, KmsProvider, ListPrefix,
    LogicalNamespace, Permissions, PhysicalNamespace, Refusal, Region, ResolveError,
    ResolveRequest, Resolved, Route, SecretBytes, SecretString, TenantId, Unavailable,
};
use zeroize::Zeroize;

use crate::proto;

/// A header value buffer that is zeroized when the last `Bytes` over it is
/// dropped, which is when the gRPC encoder has written it out (ADR 0020).
pub(crate) struct Wiped(Vec<u8>);

impl AsRef<[u8]> for Wiped {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

impl Drop for Wiped {
    fn drop(&mut self) {
        self.0.zeroize();
        #[cfg(test)]
        WIPED.with(|n| n.set(n.get() + 1));
    }
}

#[cfg(test)]
thread_local! {
    /// How many `Wiped` owners this thread has dropped, so a test can see the
    /// wipe run when the last `Bytes` goes.
    pub(crate) static WIPED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

pub(crate) fn wiped(value: &SecretBytes) -> Bytes {
    Bytes::from_owner(Wiped(value.expose().to_vec()))
}

/// The proto request for `req`. Header values are copied into buffers that
/// are wiped when the encoder lets go of them; `req`'s own copies are wiped
/// when it drops here.
#[must_use]
pub fn encode_request(req: ResolveRequest) -> proto::ResolveRequest {
    proto::ResolveRequest {
        headers: req
            .headers
            .iter()
            .map(|h| proto::Header {
                name: h.name.to_string(),
                value: wiped(&h.value),
            })
            .collect(),
        logical_namespace: req
            .logical_namespace
            .as_ref()
            .map(|n| n.as_str().to_owned())
            .unwrap_or_default(),
        route: route_to_proto(req.route).into(),
        request_id: req.request_id.unwrap_or_default(),
    }
}

/// Why a proto request could not become a [`ResolveRequest`]. Used by
/// resolvers written against this crate, such as the mock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum DecodeRequestError {
    /// `route` is `ROUTE_UNSPECIFIED` or a number this version does not know.
    #[error("unknown route")]
    UnknownRoute,
    /// A namespace route without a valid logical namespace, or `List` with
    /// one.
    #[error("logical namespace is missing, invalid, or present on list")]
    Namespace,
}

/// The [`ResolveRequest`] a proto request carries. Header names are
/// lowercased. Each value moves into a secret, copied only if the decoder's
/// buffer is shared; that buffer itself is not wiped (ADR 0020).
///
/// # Errors
///
/// [`DecodeRequestError`] for an unknown route, or a namespace that does not
/// fit the route.
pub fn decode_request(req: proto::ResolveRequest) -> Result<ResolveRequest, DecodeRequestError> {
    let route = route_from_proto(req.route).ok_or(DecodeRequestError::UnknownRoute)?;
    let logical_namespace = match (route.has_namespace(), req.logical_namespace.is_empty()) {
        (true, false) => Some(
            LogicalNamespace::try_from(req.logical_namespace)
                .map_err(|_| DecodeRequestError::Namespace)?,
        ),
        (false, true) => None,
        _ => return Err(DecodeRequestError::Namespace),
    };
    Ok(ResolveRequest {
        headers: req
            .headers
            .into_iter()
            .map(|h| Header {
                name: h.name.to_ascii_lowercase().into_boxed_str(),
                value: SecretBytes::new(Vec::from(h.value)),
            })
            .collect(),
        logical_namespace,
        route,
        request_id: (!req.request_id.is_empty()).then_some(req.request_id),
    })
}

fn defect(d: GrantDefect) -> ResolveError {
    ResolveError::InvalidGrant(d)
}

/// Decode and validate a resolver answer for a request on `route`.
///
/// Besides each field's own rule, a namespace route needs a physical
/// namespace and `List` needs a list prefix, and [`Grant::validate`] runs, so
/// a grant that decodes always serves the route it was asked for.
///
/// # Errors
///
/// [`ResolveError::InvalidGrant`] naming the first defect found.
pub fn decode_response(
    resp: proto::ResolveResponse,
    route: Route,
) -> Result<Resolved, ResolveError> {
    let mut g = resp.grant.unwrap_or_default();
    // The credential is taken first, so an `api_key` is a zeroizing secret
    // before any other check can return and drop the message.
    let upstream = decode_credential(g.upstream.take());
    let tenant = TenantId::try_from(resp.tenant_id).map_err(|e| defect(GrantDefect::Id(e)))?;
    let key_headers =
        KeyHeaders::new(&resp.key_headers).map_err(|e| defect(GrantDefect::KeyHeaders(e)))?;
    let grant = decode_grant(g, upstream, route).map_err(defect)?;
    Ok(Resolved {
        tenant,
        key_headers,
        fingerprint_ttl: secs(resp.fingerprint_ttl_seconds),
        grant,
    })
}

fn secs(s: u32) -> std::time::Duration {
    std::time::Duration::from_secs(u64::from(s))
}

fn decode_grant(
    g: proto::Grant,
    upstream: Result<Credential, GrantDefect>,
    route: Route,
) -> Result<Grant, GrantDefect> {
    let physical_namespace = non_empty(g.physical_namespace)
        .map(PhysicalNamespace::try_from)
        .transpose()
        .map_err(GrantDefect::Id)?;
    let list_prefix = non_empty(g.list_prefix)
        .map(ListPrefix::try_from)
        .transpose()
        .map_err(GrantDefect::Id)?;
    if route.has_namespace() && physical_namespace.is_none() {
        return Err(GrantDefect::MissingPhysicalNamespace);
    }
    if !route.has_namespace() && list_prefix.is_none() {
        return Err(GrantDefect::MissingListPrefix);
    }
    let region = Region::try_from(g.region).map_err(GrantDefect::Id)?;
    let upstream = upstream?;
    let kms = g.kms.map(decode_kms).transpose()?;
    let p = g.permissions.unwrap_or_default();
    let grant = Grant {
        physical_namespace,
        list_prefix,
        region,
        upstream,
        kms,
        permissions: Permissions {
            allow_delete_namespace: p.allow_delete_namespace,
            allow_patch_metadata: p.allow_patch_metadata,
            allow_copy_and_branch: p.allow_copy_and_branch,
            allow_recall: p.allow_recall,
            allow_pass_through: p.allow_pass_through,
        },
        ttl: secs(g.ttl_seconds),
    };
    grant.validate()?;
    Ok(grant)
}

fn non_empty(s: String) -> Option<String> {
    (!s.is_empty()).then_some(s)
}

fn decode_credential(c: Option<proto::Credential>) -> Result<Credential, GrantDefect> {
    use proto::credential::Source;
    match c.and_then(|c| c.source) {
        Some(Source::SecretRef(r)) if !r.is_empty() => Ok(Credential::SecretRef(r)),
        Some(Source::ApiKey(k)) if !k.is_empty() => SecretString::from_utf8(k)
            .map(Credential::ApiKey)
            .map_err(|_| GrantDefect::ApiKeyNotUtf8),
        _ => Err(GrantDefect::MissingCredential),
    }
}

fn decode_kms(k: proto::Kms) -> Result<Kms, GrantDefect> {
    let provider = match proto::KmsProvider::try_from(k.provider) {
        Ok(proto::KmsProvider::Aws) => KmsProvider::Aws,
        Ok(proto::KmsProvider::Gcp) => KmsProvider::Gcp,
        Ok(proto::KmsProvider::Unspecified) | Err(_) => {
            return Err(GrantDefect::KmsProviderUnspecified);
        }
    };
    Kms::new(provider, k.key_name, k.encryption_context).map_err(|_| GrantDefect::EmptyKmsKeyName)
}

/// The proto answer for `r`: the inverse of [`decode_response`], for
/// resolvers written against this crate, such as the mock. An `api_key` is
/// copied into the message, which is how it travels.
#[must_use]
pub fn encode_response(r: &Resolved) -> proto::ResolveResponse {
    use proto::credential::Source;
    let g = &r.grant;
    let source = match &g.upstream {
        Credential::SecretRef(s) => Source::SecretRef(s.clone()),
        Credential::ApiKey(k) => Source::ApiKey(k.expose().as_bytes().to_vec()),
    };
    proto::ResolveResponse {
        tenant_id: r.tenant.as_str().to_owned(),
        key_headers: r
            .key_headers
            .names()
            .iter()
            .map(ToString::to_string)
            .collect(),
        fingerprint_ttl_seconds: whole_secs(r.fingerprint_ttl),
        grant: Some(proto::Grant {
            physical_namespace: g
                .physical_namespace
                .as_ref()
                .map(|p| p.as_str().to_owned())
                .unwrap_or_default(),
            list_prefix: g
                .list_prefix
                .as_ref()
                .map(|p| p.as_str().to_owned())
                .unwrap_or_default(),
            region: g.region.as_str().to_owned(),
            upstream: Some(proto::Credential {
                source: Some(source),
            }),
            kms: g.kms.as_ref().map(|k| proto::Kms {
                provider: match k.provider() {
                    KmsProvider::Aws => proto::KmsProvider::Aws,
                    KmsProvider::Gcp => proto::KmsProvider::Gcp,
                }
                .into(),
                key_name: k.key_name().to_owned(),
                encryption_context: k.encryption_context().clone(),
            }),
            permissions: Some(proto::Permissions {
                allow_delete_namespace: g.permissions.allow_delete_namespace,
                allow_patch_metadata: g.permissions.allow_patch_metadata,
                allow_copy_and_branch: g.permissions.allow_copy_and_branch,
                allow_recall: g.permissions.allow_recall,
                allow_pass_through: g.permissions.allow_pass_through,
            }),
            ttl_seconds: whole_secs(g.ttl),
        }),
    }
}

fn whole_secs(d: std::time::Duration) -> u32 {
    u32::try_from(d.as_secs()).unwrap_or(u32::MAX)
}

/// The error for a non-OK gRPC status: the four refusal codes are refusals,
/// everything else is unavailability (ADR 0020).
#[must_use]
pub fn map_status(code: tonic::Code) -> ResolveError {
    use tonic::Code;
    match code {
        Code::Unauthenticated => ResolveError::Refused(Refusal::Unauthenticated),
        Code::PermissionDenied => ResolveError::Refused(Refusal::PermissionDenied),
        Code::NotFound => ResolveError::Refused(Refusal::NotFound),
        Code::InvalidArgument => ResolveError::Refused(Refusal::InvalidArgument),
        Code::DeadlineExceeded => ResolveError::Unavailable(Unavailable::DeadlineExceeded),
        Code::Unavailable => ResolveError::Unavailable(Unavailable::NotConnected),
        other => ResolveError::Unavailable(Unavailable::Status(other as i32)),
    }
}

/// The proto value for `route` (ADR 0020 fixes the numbers).
#[must_use]
pub const fn route_to_proto(route: Route) -> proto::Route {
    use proto::Route as P;
    match route {
        Route::Write => P::Write,
        Route::Query => P::Query,
        Route::AsyncCopy => P::AsyncCopy,
        Route::ExplainQuery => P::ExplainQuery,
        Route::DeleteNamespace => P::DeleteNamespace,
        Route::GetSchema => P::GetSchema,
        Route::UpdateSchema => P::UpdateSchema,
        Route::GetMetadata => P::GetMetadata,
        Route::PatchMetadata => P::PatchMetadata,
        Route::HintCacheWarm => P::HintCacheWarm,
        Route::Recall => P::Recall,
        Route::PollOperation => P::PollOperation,
        Route::List => P::List,
        Route::PassThrough => P::PassThrough,
    }
}

/// The route a proto value names; `None` for `ROUTE_UNSPECIFIED` and unknown
/// numbers.
#[must_use]
pub fn route_from_proto(value: i32) -> Option<Route> {
    Route::ALL
        .into_iter()
        .find(|r| route_to_proto(*r) as i32 == value)
}

#[cfg(test)]
#[path = "codec_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "codec_request_tests.rs"]
mod request_tests;

/// What one pushed `Invalidation` names: a tenant, and one of its
/// namespaces or, when the namespace is empty, all of them. `None` for a
/// message whose tenant or namespace is not valid, which is dropped.
#[must_use]
pub fn decode_invalidation(
    msg: proto::Invalidation,
) -> Option<(TenantId, Option<LogicalNamespace>)> {
    let tenant = TenantId::try_from(msg.tenant_id).ok()?;
    if msg.logical_namespace.is_empty() {
        return Some((tenant, None));
    }
    let ns = LogicalNamespace::parse(&msg.logical_namespace).ok()?;
    Some((tenant, Some(ns)))
}
