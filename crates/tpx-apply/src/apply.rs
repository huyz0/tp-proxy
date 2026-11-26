//! One record, from its captured body to its verdict: read a claim check,
//! turn the body back into the client's, resolve it again, check the
//! grant, rebuild the body as the proxy would forward it, and send it to
//! turbopuffer with the grant's key.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use bytes::Bytes;
use tpx_core::capture::{CaptureRecord, RecordMeta};
use tpx_core::{
    Header, LogicalNamespace, PhysicalNamespace, Region, ResolveError, ResolveRequest, Resolved,
    Resolver, Route, SecretBytes,
};
use tpx_json::{Rules, Scanner};

use crate::body::{self, BodyError, reshape};
use crate::claim::{ClaimError, Claims, resolve as read_claim};
use crate::credentials::{Credentials, key_for};
use crate::identity::{APPLY_HEADER, Identity};
use crate::outcome::{Failure, Skip, Verdict, error_message};
use crate::retry::{Retry, backoff, retried, route_request};
use crate::transport::{Request, Transport};

/// The encryption context's field name the proxy uses unless configured
/// otherwise (`context_field` in the filter's config).
pub const CONTEXT_FIELD: &str = "encryption_context";

/// The headers the applier sets on every resolve; an identity header of
/// one of these names is dropped, so it cannot shadow them.
pub const RESERVED: [&str; 4] = [":method", ":path", "x-request-id", APPLY_HEADER];

/// How an [`Applier`] applies.
#[derive(Debug, Clone)]
pub struct Options {
    /// turbopuffer's base URL for each grant region, such as
    /// `https://gcp-us-central1.turbopuffer.com`.
    pub endpoints: BTreeMap<Region, String>,
    /// Copy sources, captured physical name to the logical name the
    /// target's identity resolves; `None` skips every record that copies
    /// or branches.
    pub copies: Option<BTreeMap<PhysicalNamespace, LogicalNamespace>>,
    /// Backoff for an unavailable resolver and for turbopuffer.
    pub retry: Retry,
    /// The name of the context field in the encryption member; the
    /// proxy's `context_field`.
    pub context_field: Box<str>,
    /// Refuse a grant whose tenant is not the record's. Turn off only to
    /// apply one tenant's records into another's namespaces.
    pub same_tenant: bool,
}

impl Options {
    /// `endpoints`, copies off, `retry`, the proxy's default context field,
    /// and the same tenant required.
    #[must_use]
    pub fn new(endpoints: BTreeMap<Region, String>, retry: Retry) -> Self {
        Self {
            endpoints,
            copies: None,
            retry,
            context_field: CONTEXT_FIELD.into(),
            same_tenant: true,
        }
    }
}

/// Applies records. Cheap to share: every part is behind an `Arc` or
/// borrowed per call.
pub struct Applier<R, T> {
    resolver: R,
    transport: T,
    identity: Arc<dyn Identity>,
    credentials: Arc<dyn Credentials>,
    claims: Arc<dyn Claims>,
    options: Options,
}

impl<R, T> fmt::Debug for Applier<R, T> {
    // Identity values and keys are secrets: only the options show.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Applier")
            .field("options", &self.options)
            .finish_non_exhaustive()
    }
}

/// `msg` with the grant's key name and every context value replaced, so
/// an upstream error that echoes them cannot carry them into a verdict.
fn scrub(msg: String, kms: Option<&tpx_core::Kms>) -> String {
    let Some(k) = kms else { return msg };
    let mut out = msg;
    let secrets =
        std::iter::once(k.key_name()).chain(k.encryption_context().values().map(String::as_str));
    for s in secrets.filter(|s| !s.is_empty()) {
        out = out.replace(s, tpx_core::REDACTED);
    }
    out
}

/// A resolve that ended without a usable grant.
fn resolve_failure(e: ResolveError) -> Failure {
    match e {
        ResolveError::Refused(r) => Failure::Refused(r),
        ResolveError::InvalidGrant(d) => Failure::InvalidGrant(d),
        ResolveError::Unavailable(_) => Failure::ResolverUnavailable,
    }
}

impl<R: Resolver, T: Transport> Applier<R, T> {
    /// An applier resolving through `resolver`, presenting `identity`,
    /// reading `secret_ref` keys from `credentials` and claim checks from
    /// `claims`, and sending through `transport`.
    pub fn new(
        resolver: R,
        transport: T,
        identity: Arc<dyn Identity>,
        credentials: Arc<dyn Credentials>,
        claims: Arc<dyn Claims>,
        options: Options,
    ) -> Self {
        Self {
            resolver,
            transport,
            identity,
            credentials,
            claims,
            options,
        }
    }

    /// The resolver.
    #[must_use]
    pub const fn resolver(&self) -> &R {
        &self.resolver
    }

    /// The transport.
    #[must_use]
    pub const fn transport(&self) -> &T {
        &self.transport
    }

    /// The options.
    #[must_use]
    pub const fn options(&self) -> &Options {
        &self.options
    }

    /// Resolve `logical` for `meta`, retrying while the resolver is
    /// unavailable.
    async fn resolve(
        &self,
        meta: &RecordMeta,
        logical: &LogicalNamespace,
        method: &str,
        path: &str,
    ) -> Result<Resolved, Failure> {
        let mut headers = self.identity.headers(meta, logical);
        headers.retain(|h| !RESERVED.contains(&&*h.name));
        let pseudo = [
            (":method", method),
            (":path", path),
            ("x-request-id", meta.request_id.as_str()),
            (APPLY_HEADER, "1"),
        ];
        headers.extend(pseudo.into_iter().map(|(n, v)| Header {
            name: n.into(),
            value: SecretBytes::from(v.as_bytes()),
        }));
        let mut attempts = 0;
        loop {
            attempts += 1;
            let req = ResolveRequest {
                headers: headers.clone(),
                logical_namespace: Some(logical.clone()),
                route: meta.route,
                request_id: Some(meta.request_id.clone()),
            };
            match self.resolver.resolve(req).await {
                Ok(r) => return Ok(r),
                Err(ResolveError::Unavailable(_)) if attempts < self.options.retry.max_attempts => {
                    tokio::time::sleep(backoff(&self.options.retry, attempts, None)).await;
                }
                Err(e) => return Err(resolve_failure(e)),
            }
        }
    }

    /// The body as captured, or the claim-checked object.
    async fn captured(&self, record: &CaptureRecord) -> Result<Bytes, Failure> {
        match &record.meta.claim_check {
            None => Ok(Bytes::copy_from_slice(&record.value)),
            Some(c) => read_claim(&*self.claims, c).await.map_err(|e| match e {
                ClaimError::Mismatch => Failure::ClaimMismatch,
                ClaimError::Unreadable(_) => Failure::ClaimUnreadable,
            }),
        }
    }

    /// Apply `record` to `target`, a logical namespace as a client would
    /// name it (the record's own `meta.logical` to apply it where it was
    /// written).
    pub async fn apply(&self, record: &CaptureRecord, target: &LogicalNamespace) -> Verdict {
        match self.try_apply(record, target).await {
            Ok(v) => v,
            Err(f) => Verdict::Failed(f),
        }
    }

    async fn try_apply(
        &self,
        record: &CaptureRecord,
        target: &LogicalNamespace,
    ) -> Result<Verdict, Failure> {
        let m = &record.meta;
        if m.dead_letter.is_some() || !m.status.is_some_and(|s| (200..300).contains(&s)) {
            return Err(Failure::NotAppliable);
        }
        let route = m.route;
        let (method, path) = route_request(route, target).ok_or(Failure::NotAppliable)?;
        let copies = self.options.copies.as_ref();
        if route == Route::AsyncCopy && copies.is_none() {
            return Ok(Verdict::Skipped(Skip::DependsOnSource));
        }
        let captured = self.captured(record).await?;
        let shaped = reshape(route, &captured, copies).map_err(|e| match e {
            BodyError::Invalid(_) => Failure::InvalidBody,
            BodyError::UnmappedSource(_) => Failure::UnmappedSource,
        })?;
        if shaped.depends_on_source && copies.is_none() {
            return Ok(Verdict::Skipped(Skip::DependsOnSource));
        }
        let resolved = self.resolve(m, target, method, &path).await?;
        let grant = &resolved.grant;
        if self.options.same_tenant && resolved.tenant != m.tenant {
            return Err(Failure::OtherTenant);
        }
        let copies_allowed = grant.permissions.allow_copy_and_branch;
        if !grant.permissions.permits(route) || (shaped.depends_on_source && !copies_allowed) {
            return Err(Failure::NotPermitted);
        }
        let physical = grant.physical_for(route).map_err(Failure::InvalidGrant)?;
        let sources = self
            .sources(m, route, (method, &path), &shaped.body, &resolved)
            .await?;
        let body = self.rebuild(route, &shaped.body, grant.kms.as_ref(), &sources)?;
        let api_key = key_for(&grant.upstream, &*self.credentials).ok_or(Failure::NoCredential)?;
        let base = self
            .options
            .endpoints
            .get(&grant.region)
            .ok_or(Failure::NoEndpoint)?;
        let upstream =
            tpx_route::rewrite_path(route, &path, physical).ok_or(Failure::NotAppliable)?;
        let req = Request {
            method,
            url: format!("{}{upstream}", base.trim_end_matches('/')),
            api_key,
            content_type: m.content_type.clone(),
            body: body.into(),
        };
        self.send(route, &req, grant.kms.as_ref(), shaped.conditional)
            .await
    }

    /// Each source the body names, resolved with the record's identity
    /// and the target request's `:method` and `:path`, and required to be the target tenant's (ADR 0009).
    async fn sources(
        &self,
        meta: &RecordMeta,
        route: Route,
        (method, path): (&str, &str),
        body: &[u8],
        target: &Resolved,
    ) -> Result<BTreeMap<String, PhysicalNamespace>, Failure> {
        let mut out = BTreeMap::new();
        for name in body::sources(route, body).map_err(|_| Failure::InvalidBody)? {
            let logical = LogicalNamespace::parse(&name).map_err(|_| Failure::InvalidBody)?;
            // As the filter does: the request's own headers, `:path`
            // naming the target, and the source as the namespace asked.
            let r = self.resolve(meta, &logical, method, path).await?;
            if r.tenant != target.tenant {
                return Err(Failure::OtherTenant);
            }
            let p = r.grant.physical_for(route).map_err(Failure::InvalidGrant)?;
            out.insert(name, p.clone());
        }
        Ok(out)
    }

    /// The client's body as the proxy forwards it: sources physical, the
    /// grant's member inserted, through the proxy's own scanner and rules.
    fn rebuild(
        &self,
        route: Route,
        body: &[u8],
        kms: Option<&tpx_core::Kms>,
        sources: &BTreeMap<String, PhysicalNamespace>,
    ) -> Result<Vec<u8>, Failure> {
        let (rules, member) = match route {
            Route::Write => (
                Rules::turbopuffer_write(),
                tpx_filter::encryption::WRITE_MEMBER,
            ),
            Route::AsyncCopy => (
                Rules::turbopuffer_async_copy(),
                tpx_filter::encryption::ASYNC_COPY_MEMBER,
            ),
            _ => return Ok(body.to_vec()),
        };
        let insert = kms
            .map(|k| tpx_filter::encryption::member_named(member, k, &self.options.context_field));
        let map = |_: &str, l: tpx_core::LogicalNamespaceRef<'_>| sources.get(l.as_str()).cloned();
        let mut s = Scanner::with(Arc::new(rules), insert, map);
        let out = s
            .feed(body)
            .map_err(|_| Failure::InvalidBody)?
            .bytes()
            .to_vec();
        s.finish().map_err(|_| Failure::InvalidBody)?;
        Ok(out)
    }

    /// Send `req`, retrying the answers that mean "not now".
    async fn send(
        &self,
        route: Route,
        req: &Request,
        kms: Option<&tpx_core::Kms>,
        conditional: Vec<&'static str>,
    ) -> Result<Verdict, Failure> {
        let retry = &self.options.retry;
        let mut attempts = 0;
        loop {
            attempts += 1;
            let (status, after) = match self.transport.send(req).await {
                Ok(r) if (200..300).contains(&r.status) => {
                    return Ok(Verdict::Applied {
                        status: r.status,
                        attempts,
                        conditional,
                    });
                }
                Ok(r) if r.status == 404 && route == Route::DeleteNamespace => {
                    return Ok(Verdict::Applied {
                        status: r.status,
                        attempts,
                        conditional,
                    });
                }
                Ok(r) if !retried(r.status) => {
                    return Err(Failure::Rejected {
                        status: r.status,
                        error: scrub(error_message(&r.body), kms),
                    });
                }
                Ok(r) => (Some(r.status), r.retry_after),
                Err(_) => (None, None),
            };
            if attempts >= retry.max_attempts {
                return Err(Failure::RetriesExhausted { status });
            }
            tokio::time::sleep(backoff(retry, attempts, after)).await;
        }
    }
}

#[cfg(test)]
#[path = "apply_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "apply_send_tests.rs"]
mod send_tests;
