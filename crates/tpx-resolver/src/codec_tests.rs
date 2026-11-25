use std::collections::BTreeMap;
use std::time::Duration;

use tpx_core::{ErrorCode, IdKind, IdReason, InvalidId, KeyHeadersError};

use super::*;
use crate::proto::credential::Source;

fn full() -> proto::ResolveResponse {
    proto::ResolveResponse {
        tenant_id: "acme".to_owned(),
        key_headers: vec!["X-Tenant".to_owned(), ":authority".to_owned()],
        fingerprint_ttl_seconds: 30,
        grant: Some(proto::Grant {
            physical_namespace: "t_acme__orders".to_owned(),
            list_prefix: "t_acme__".to_owned(),
            region: "local".to_owned(),
            upstream: Some(proto::Credential {
                source: Some(Source::SecretRef("tpuf-local".to_owned())),
            }),
            kms: Some(proto::Kms {
                provider: proto::KmsProvider::Aws.into(),
                key_name: "arn:aws:kms:us-east-1:0:key/acme".to_owned(),
                encryption_context: BTreeMap::from([("tenant".to_owned(), "acme".to_owned())]),
            }),
            permissions: Some(proto::Permissions {
                allow_delete_namespace: true,
                allow_patch_metadata: false,
                allow_copy_and_branch: true,
                allow_recall: false,
                allow_pass_through: true,
            }),
            ttl_seconds: 60,
        }),
    }
}

fn grant_mut(r: &mut proto::ResolveResponse) -> &mut proto::Grant {
    r.grant.as_mut().unwrap()
}

fn rejected(r: proto::ResolveResponse, route: Route) -> GrantDefect {
    match decode_response(r, route) {
        Err(ResolveError::InvalidGrant(d)) => d,
        other => panic!("expected invalid_grant, got {other:?}"),
    }
}

#[test]
fn a_full_answer_decodes_into_core_types() {
    let ok = decode_response(full(), Route::Query).unwrap();
    assert_eq!(ok.tenant.as_str(), "acme");
    let names: Vec<&str> = ok.key_headers.names().iter().map(|n| &**n).collect();
    assert_eq!(names, [":authority", "x-tenant"]);
    assert_eq!(ok.fingerprint_ttl, Duration::from_secs(30));
    let g = &ok.grant;
    assert_eq!(
        g.physical_for(Route::Query).unwrap().as_str(),
        "t_acme__orders"
    );
    assert_eq!(g.list_prefix().unwrap().as_str(), "t_acme__");
    assert_eq!(g.region.as_str(), "local");
    assert!(matches!(&g.upstream, Credential::SecretRef(r) if r == "tpuf-local"));
    let kms = g.kms.as_ref().unwrap();
    assert_eq!(kms.provider(), KmsProvider::Aws);
    assert_eq!(kms.key_name(), "arn:aws:kms:us-east-1:0:key/acme");
    assert_eq!(kms.encryption_context()["tenant"], "acme");
    assert!(g.permissions.allow_delete_namespace && g.permissions.allow_copy_and_branch);
    assert!(!g.permissions.allow_patch_metadata && !g.permissions.allow_recall);
    assert!(g.permissions.allow_pass_through);
    assert_eq!(g.ttl, Duration::from_mins(1));
}

#[test]
fn absent_optional_parts_take_their_safe_defaults() {
    let mut r = full();
    let g = grant_mut(&mut r);
    g.kms = None;
    g.permissions = None;
    g.list_prefix.clear();
    g.ttl_seconds = 0;
    r.fingerprint_ttl_seconds = 0;
    let ok = decode_response(r, Route::Write).unwrap();
    assert!(ok.grant.kms.is_none());
    assert_eq!(ok.grant.permissions, Permissions::default());
    assert!(ok.grant.list_prefix.is_none());
    assert_eq!(ok.grant.ttl, Duration::ZERO);
    assert_eq!(ok.fingerprint_ttl, Duration::ZERO);

    let mut gcp = full();
    let k = grant_mut(&mut gcp).kms.as_mut().unwrap();
    k.provider = proto::KmsProvider::Gcp.into();
    k.encryption_context.clear();
    let kms = decode_response(gcp, Route::Write)
        .unwrap()
        .grant
        .kms
        .unwrap();
    assert_eq!(kms.provider(), KmsProvider::Gcp);
    assert!(kms.encryption_context().is_empty());
}

#[test]
fn list_needs_only_a_prefix() {
    let mut r = full();
    grant_mut(&mut r).physical_namespace.clear();
    let ok = decode_response(r, Route::List).unwrap();
    assert!(ok.grant.physical_namespace.is_none());
    assert_eq!(ok.grant.list_prefix().unwrap().as_str(), "t_acme__");
}

/// P05-AC1: an empty `key_headers` is an invalid grant.
#[test]
fn p05_ac1_empty_key_headers_is_invalid_grant() {
    let mut r = full();
    r.key_headers.clear();
    let err = decode_response(r, Route::Query).unwrap_err();
    assert_eq!(
        err,
        ResolveError::InvalidGrant(GrantDefect::KeyHeaders(KeyHeadersError::Empty))
    );
    assert_eq!(err.code(), ErrorCode::InvalidGrant);
    assert!(!err.is_cacheable());
}

type Edit = fn(&mut proto::ResolveResponse);

fn check(cases: &[(&str, Edit, Route, GrantDefect)]) {
    for (name, edit, route, want) in cases {
        let mut r = full();
        edit(&mut r);
        assert_eq!(rejected(r, *route), *want, "{name}");
    }
}

fn id(kind: IdKind, reason: IdReason) -> GrantDefect {
    GrantDefect::Id(InvalidId { kind, reason })
}

fn cred(r: &mut proto::ResolveResponse, source: Option<Source>) {
    grant_mut(r).upstream = Some(proto::Credential { source });
}

#[test]
fn invalid_identifiers_are_rejected() {
    use IdKind::{PhysicalNamespace as Phys, Region as Reg, Tenant};
    use IdReason::{DotSegment, Empty, InvalidByte, TooLong};
    check(&[
        (
            "empty tenant",
            |r| r.tenant_id.clear(),
            Route::Query,
            id(Tenant, Empty),
        ),
        (
            "tenant byte",
            |r| r.tenant_id = "ac me".into(),
            Route::Query,
            id(Tenant, InvalidByte),
        ),
        (
            "empty region",
            |r| grant_mut(r).region.clear(),
            Route::Query,
            id(Reg, Empty),
        ),
        (
            "bad region",
            |r| grant_mut(r).region = "us/e".into(),
            Route::Query,
            id(Reg, InvalidByte),
        ),
        (
            "bad physical",
            |r| grant_mut(r).physical_namespace = "a/b".into(),
            Route::Query,
            id(Phys, InvalidByte),
        ),
        (
            "dot physical",
            |r| grant_mut(r).physical_namespace = "..".into(),
            Route::Query,
            id(Phys, DotSegment),
        ),
        (
            "long physical",
            |r| grant_mut(r).physical_namespace = "a".repeat(129),
            Route::Query,
            id(Phys, TooLong),
        ),
        (
            "bad prefix",
            |r| grant_mut(r).list_prefix = "t a".into(),
            Route::Query,
            id(IdKind::ListPrefix, InvalidByte),
        ),
    ]);
}

#[test]
fn grants_that_cannot_serve_the_route_are_rejected() {
    use GrantDefect::{MissingListPrefix, MissingPhysicalNamespace, PhysicalOutsidePrefix};
    let bad_name = GrantDefect::KeyHeaders(KeyHeadersError::InvalidName);
    check(&[
        (
            "bad key header",
            |r| r.key_headers = vec!["x tenant".into()],
            Route::Query,
            bad_name,
        ),
        (
            "no grant",
            |r| r.grant = None,
            Route::Query,
            MissingPhysicalNamespace,
        ),
        (
            "no grant, list",
            |r| r.grant = None,
            Route::List,
            MissingListPrefix,
        ),
        (
            "no physical",
            |r| grant_mut(r).physical_namespace.clear(),
            Route::Write,
            MissingPhysicalNamespace,
        ),
        (
            "no prefix on list",
            |r| grant_mut(r).list_prefix.clear(),
            Route::List,
            MissingListPrefix,
        ),
        (
            "no prefix on pass-through",
            |r| grant_mut(r).list_prefix.clear(),
            Route::PassThrough,
            MissingListPrefix,
        ),
        (
            "outside prefix",
            |r| grant_mut(r).physical_namespace = "t_o__a".into(),
            Route::Query,
            PhysicalOutsidePrefix,
        ),
    ]);
}

#[test]
fn bad_credentials_and_keys_are_rejected() {
    use GrantDefect::{ApiKeyNotUtf8, EmptyKmsKeyName, KmsProviderUnspecified, MissingCredential};
    check(&[
        (
            "no credential",
            |r| grant_mut(r).upstream = None,
            Route::Query,
            MissingCredential,
        ),
        (
            "no source",
            |r| cred(r, None),
            Route::Query,
            MissingCredential,
        ),
        (
            "empty ref",
            |r| cred(r, Some(Source::SecretRef(String::new()))),
            Route::Query,
            MissingCredential,
        ),
        (
            "empty key",
            |r| cred(r, Some(Source::ApiKey(Vec::new()))),
            Route::Query,
            MissingCredential,
        ),
        (
            "non-utf8 key",
            |r| cred(r, Some(Source::ApiKey(vec![0xff]))),
            Route::Query,
            ApiKeyNotUtf8,
        ),
        (
            "unspecified",
            |r| grant_mut(r).kms.as_mut().unwrap().provider = 0,
            Route::Write,
            KmsProviderUnspecified,
        ),
        (
            "unknown provider",
            |r| grant_mut(r).kms.as_mut().unwrap().provider = 9,
            Route::Write,
            KmsProviderUnspecified,
        ),
        (
            "empty key name",
            |r| grant_mut(r).kms.as_mut().unwrap().key_name.clear(),
            Route::Write,
            EmptyKmsKeyName,
        ),
    ]);
}

// Comparing through a helper keeps `expose()` out of the assertion macros,
// which `xtask secrets` checks in tests too.
fn api_key_is(c: &Credential, want: &str) -> bool {
    matches!(c, Credential::ApiKey(k) if k.expose() == want)
}

/// P05-AC5: an `api_key` credential never appears when the decoded grant is
/// formatted for a log, nor does the error for a bad one.
#[test]
fn p05_ac5_api_key_is_not_in_formatted_grant() {
    let mut r = full();
    grant_mut(&mut r).upstream = Some(proto::Credential {
        source: Some(Source::ApiKey(b"tpuf_live_s3cr3t".to_vec())),
    });
    let ok = decode_response(r, Route::Query).unwrap();
    assert!(api_key_is(&ok.grant.upstream, "tpuf_live_s3cr3t"));
    let dbg = format!("{ok:?}");
    assert!(!dbg.contains("tpuf_live_s3cr3t"), "{dbg}");
    assert!(!dbg.contains("arn:aws:kms"), "{dbg}");
    assert!(dbg.contains("t_acme__orders"), "{dbg}");

    let mut bad = full();
    cred(&mut bad, Some(Source::ApiKey(b"tpuf_\xff_s3cr3t".to_vec())));
    let err = format!("{:?}", decode_response(bad, Route::Query));
    assert!(!err.contains("s3cr3t"), "{err}");
    // A key in a response refused for another reason never prints either.
    let mut other = full();
    other.tenant_id.clear();
    cred(
        &mut other,
        Some(Source::ApiKey(b"tpuf_live_s3cr3t".to_vec())),
    );
    let err = format!("{:?}", decode_response(other, Route::Query));
    assert!(!err.contains("s3cr3t") && err.contains("Tenant"), "{err}");
}

/// P05-AC2: the four refusal codes refuse; everything else, including
/// `DEADLINE_EXCEEDED` and `UNAVAILABLE`, is unavailable.
#[test]
fn p05_ac2_status_codes_map_to_refused_or_unavailable() {
    use tonic::Code;
    assert_eq!(
        map_status(Code::PermissionDenied),
        ResolveError::Refused(Refusal::PermissionDenied)
    );
    assert_eq!(
        map_status(Code::DeadlineExceeded),
        ResolveError::Unavailable(Unavailable::DeadlineExceeded)
    );
    assert_eq!(
        map_status(Code::Unavailable),
        ResolveError::Unavailable(Unavailable::NotConnected)
    );
    let refusals = [
        (Code::Unauthenticated, Refusal::Unauthenticated),
        (Code::NotFound, Refusal::NotFound),
        (Code::InvalidArgument, Refusal::InvalidArgument),
    ];
    for (code, want) in refusals {
        assert_eq!(map_status(code), ResolveError::Refused(want), "{code:?}");
    }
    for code in [
        Code::Cancelled,
        Code::Unknown,
        Code::AlreadyExists,
        Code::ResourceExhausted,
        Code::FailedPrecondition,
        Code::Aborted,
        Code::OutOfRange,
        Code::Unimplemented,
        Code::Internal,
        Code::DataLoss,
    ] {
        let err = map_status(code);
        assert_eq!(
            err,
            ResolveError::Unavailable(Unavailable::Status(code as i32))
        );
        assert_eq!(err.code(), ErrorCode::ResolverUnavailable);
    }
}
