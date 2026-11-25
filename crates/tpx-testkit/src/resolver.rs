//! The mock resolver's behaviour, chosen by the `x-tenant` header's prefix
//! (`docs/plan/03-testing-and-performance.md`). `FakeResolver` here and the
//! `tpx-mock-resolver` binary both answer from [`prefix_plan`], so a tier 1
//! test and a Docker test see the same tenant behave the same way.
//!
//! | `x-tenant` | Answer |
//! | --- | --- |
//! | absent | refused, `UNAUTHENTICATED` |
//! | `refuse-*` | refused, `PERMISSION_DENIED` |
//! | `boom-*` | unavailable (`UNAVAILABLE`) |
//! | `slow-<ms>-*` | after `<ms>` milliseconds, the answer for `*`'s shape |
//! | `nokms-*` | a grant without `kms` |
//! | `noctx-*` | a key with an empty encryption context |
//! | `ref-<name>--*` | the answer for `*`'s shape, with `secret_ref` `<name>` |
//! | `region-<r>-*` | the answer for `*`'s shape, in region `<r>`; a region with dashes ends at `--` (`region-gcp-us-central1--acme`) |
//! | `noperm-*` | the full grant with no permissions |
//! | anything else | the full grant |
//!
//! The logical namespace can change the answer too, so a copy or branch
//! source can be one the tenant does not have (P08):
//!
//! | Namespace | Answer |
//! | --- | --- |
//! | `unmapped-*` | refused, `NOT_FOUND` |
//! | `down-*` | unavailable (`UNAVAILABLE`) |
//! | `foreign-*` | a grant for tenant `foreign`, `t_foreign__<logical>` |
//!
//! The tenant id is the whole header value. The full grant has physical
//! namespace `t_<tenant>__<logical>`, list prefix `t_<tenant>__`, region
//! `local` (or `<r>`), credential `secret_ref: tpuf-local`, an AWS key
//! `arn:aws:kms:local:000000000000:key/<tenant>` with context
//! `{"tenant": "<tenant>"}`, every permission, 60 s TTLs and
//! `key_headers: ["x-tenant"]`. A value that cannot make a valid tenant or
//! namespace is refused as `INVALID_ARGUMENT`.

use std::collections::BTreeMap;
use std::time::Duration;

use tpx_core::{
    Credential, Grant, KeyHeaders, Kms, KmsProvider, ListPrefix, Permissions, PhysicalNamespace,
    Refusal, Region, ResolveError, ResolveRequest, Resolved, TenantId, Unavailable,
};

/// The header the mock reads.
pub const TENANT_HEADER: &str = "x-tenant";

/// The credential every mock grant names.
pub const MOCK_SECRET_REF: &str = "tpuf-local";

/// How long every mock answer may be cached.
pub const MOCK_TTL: Duration = Duration::from_mins(1);

/// What the mock does with one request: wait `delay`, then answer `outcome`.
#[derive(Debug)]
pub struct Plan {
    /// How long to wait before answering.
    pub delay: Duration,
    /// The answer.
    pub outcome: Result<Resolved, ResolveError>,
}

fn refused(r: Refusal) -> Plan {
    Plan {
        delay: Duration::ZERO,
        outcome: Err(ResolveError::Refused(r)),
    }
}

/// The mock's answer to `req`.
#[must_use]
pub fn prefix_plan(req: &ResolveRequest) -> Plan {
    let Some(value) = req.headers.iter().find(|h| &*h.name == TENANT_HEADER) else {
        return refused(Refusal::Unauthenticated);
    };
    let Ok(tenant) = std::str::from_utf8(value.value.expose()) else {
        return refused(Refusal::InvalidArgument);
    };
    if tenant.starts_with("refuse-") {
        return refused(Refusal::PermissionDenied);
    }
    let ns = req.logical_namespace.as_ref().map_or("", |n| n.as_str());
    if ns.starts_with("unmapped-") {
        return refused(Refusal::NotFound);
    }
    if tenant.starts_with("boom-") || ns.starts_with("down-") {
        return Plan {
            delay: Duration::ZERO,
            outcome: Err(ResolveError::Unavailable(Unavailable::NotConnected)),
        };
    }
    // `slow-<ms>-` composes with the shapes: `slow-20-nokms-acme` waits, then
    // answers without a key.
    let (delay, shape) = match tenant.strip_prefix("slow-") {
        None => (Duration::ZERO, tenant),
        Some(rest) => match rest.split_once('-') {
            Some((ms, shape)) if !shape.is_empty() => match ms.parse::<u64>() {
                Ok(ms) => (Duration::from_millis(ms), shape),
                Err(_) => return refused(Refusal::InvalidArgument),
            },
            _ => return refused(Refusal::InvalidArgument),
        },
    };
    match full(tenant, shape, req) {
        Some(resolved) => Plan {
            delay,
            outcome: Ok(resolved),
        },
        None => refused(Refusal::InvalidArgument),
    }
}

fn full(tenant: &str, shape: &str, req: &ResolveRequest) -> Option<Resolved> {
    // `ref-<name>--` names the grant's `secret_ref`, for deploy configs
    // whose `credential_files` use their own names (P12 docs tier).
    let (secret_ref, shape) = match shape.strip_prefix("ref-") {
        Some(rest) => rest.split_once("--")?,
        None => (MOCK_SECRET_REF, shape),
    };
    // `region-<r>-` picks the region and composes with the other shapes.
    // A region with dashes in its name ends at `--`:
    // `region-gcp-us-central1--acme`.
    let (region, shape) = match shape.strip_prefix("region-") {
        Some(rest) => rest.split_once("--").or_else(|| rest.split_once('-'))?,
        None => ("local", shape),
    };
    // A `foreign-` namespace belongs to another tenant.
    let foreign = req
        .logical_namespace
        .as_ref()
        .is_some_and(|n| n.as_str().starts_with("foreign-"));
    let tenant = if foreign { "foreign" } else { tenant };
    let prefix = format!("t_{tenant}__");
    let physical_namespace = match &req.logical_namespace {
        Some(ns) => Some(PhysicalNamespace::parse(&format!("{prefix}{ns}")).ok()?),
        None => None,
    };
    let kms = if shape.starts_with("nokms-") {
        None
    } else {
        let context = if shape.starts_with("noctx-") {
            BTreeMap::new()
        } else {
            BTreeMap::from([("tenant".to_owned(), tenant.to_owned())])
        };
        let key = format!("arn:aws:kms:local:000000000000:key/{tenant}");
        Some(Kms::new(KmsProvider::Aws, key, context).ok()?)
    };
    Some(Resolved {
        tenant: TenantId::parse(tenant).ok()?,
        key_headers: KeyHeaders::new([TENANT_HEADER]).ok()?,
        fingerprint_ttl: MOCK_TTL,
        grant: Grant {
            physical_namespace,
            list_prefix: Some(ListPrefix::parse(&prefix).ok()?),
            region: Region::parse(region).ok()?,
            upstream: Credential::SecretRef(secret_ref.to_owned()),
            kms,
            permissions: if shape.starts_with("noperm-") {
                Permissions::default()
            } else {
                Permissions::ALL
            },
            ttl: MOCK_TTL,
        },
    })
}

#[cfg(test)]
#[path = "resolver_tests.rs"]
mod tests;
