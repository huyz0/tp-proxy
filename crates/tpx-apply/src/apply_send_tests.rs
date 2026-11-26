use std::fmt::Write as _;
use std::sync::Arc;
use std::time::Duration;

use object_store::memory::InMemory;
use object_store::path::Path as ObjectPath;
use object_store::{ObjectStoreExt as _, PutPayload};
use sha2::{Digest as _, Sha256};
use tpx_core::capture::{ClaimCheck, DeadLetterReason};
use tpx_core::{GrantDefect, Route};

use super::*;
use crate::claim::StoreClaims;
use crate::identity::HeaderIdentity;
use crate::testing::{
    KEY, ROWS, applied, no_claims, ns, record, rig, rig_identity, rig_with, sent, write,
};

/// P15-AC7: a claim-checked body is sent only when its SHA-256 matches.
#[tokio::test]
async fn p15_ac7_a_claim_checked_body_is_verified() {
    let store = InMemory::new();
    store
        .put(
            &ObjectPath::from("t_acme__orders/abc"),
            PutPayload::from_static(ROWS.as_bytes()),
        )
        .await
        .unwrap();
    let claims: Arc<dyn crate::claim::Claims> =
        Arc::new(StoreClaims::new(Arc::new(store), "s3://caps/"));
    let r = rig_with(|_| {}, claims);
    let mut rec = write("acme", "orders", "");
    let check = |digest: &[u8]| ClaimCheck {
        url: "s3://caps/t_acme__orders/abc".into(),
        sha256: Sha256::digest(digest).into(),
    };
    rec.meta.claim_check = Some(check(ROWS.as_bytes()));
    assert!(applied(&r.applier.apply(&rec, &ns("orders")).await));
    assert_eq!(sent(&r)[0].3["upsert_rows"][1]["id"], 2);
    rec.meta.claim_check = Some(check(b"something else"));
    let v = r.applier.apply(&rec, &ns("orders")).await;
    assert_eq!(v, Verdict::Failed(Failure::ClaimMismatch));
    rec.meta.claim_check.as_mut().unwrap().url = "s3://caps/missing".into();
    let v = r.applier.apply(&rec, &ns("orders")).await;
    assert_eq!(v, Verdict::Failed(Failure::ClaimUnreadable));
    assert_eq!(sent(&r).len(), 1);
}

#[tokio::test(start_paused = true)]
async fn turbopuffer_is_retried_on_not_now_and_answered_otherwise() {
    let r = rig();
    r.transport().then(429, Some(Duration::from_millis(100)));
    r.transport().then(503, None);
    #[allow(clippy::disallowed_methods)] // paused test time, not the real clock
    let started = tokio::time::Instant::now();
    let v = r
        .applier
        .apply(&write("acme", "orders", ROWS), &ns("orders"))
        .await;
    assert_eq!(
        v,
        Verdict::Applied {
            status: 200,
            attempts: 3,
            conditional: vec![]
        }
    );
    assert_eq!(started.elapsed(), Duration::from_millis(100 + 20));
    for _ in 0..3 {
        r.transport().then(502, None);
    }
    let v = r
        .applier
        .apply(&write("acme", "orders", ROWS), &ns("orders"))
        .await;
    assert_eq!(
        v,
        Verdict::Failed(Failure::RetriesExhausted { status: Some(502) })
    );
    for _ in 0..3 {
        r.transport()
            .script
            .lock()
            .unwrap()
            .push_back(Err(crate::TransportError("refused".into())));
    }
    let v = r
        .applier
        .apply(&write("acme", "orders", ROWS), &ns("orders"))
        .await;
    assert_eq!(
        v,
        Verdict::Failed(Failure::RetriesExhausted { status: None })
    );
    r.transport().then(400, None);
    let v = r
        .applier
        .apply(&write("acme", "orders", ROWS), &ns("orders"))
        .await;
    assert_eq!(
        v,
        Verdict::Failed(Failure::Rejected {
            status: 400,
            error: "scripted".into()
        })
    );
}

#[tokio::test]
async fn other_routes_conditions_and_records_that_cannot_be_applied() {
    let r = rig();
    // A delete of a namespace already gone is applied: a repeat finds it so.
    let del = record("acme", "gone", Route::DeleteNamespace, "d", "");
    let v = r.applier.apply(&del, &ns("gone")).await;
    assert!(matches!(v, Verdict::Applied { status: 404, .. }), "{v:?}");
    assert_eq!(sent(&r)[0].0, "DELETE");
    let v = r
        .applier
        .apply(&write("acme", "orders", ROWS), &ns("orders"))
        .await;
    assert!(applied(&v), "{v:?}");
    let cond = r#"{"delete_by_filter":["id","Eq",1]}"#;
    let v = r
        .applier
        .apply(&write("acme", "orders", cond), &ns("orders"))
        .await;
    assert!(
        matches!(&v, Verdict::Applied { conditional, .. } if conditional == &["delete_by_filter"]),
        "{v:?}"
    );
    let schema = record(
        "acme",
        "orders",
        Route::UpdateSchema,
        "s",
        r#"{"v":{"type":"string"}}"#,
    );
    let v = r.applier.apply(&schema, &ns("orders")).await;
    assert!(applied(&v), "{v:?}");
    assert_eq!(
        sent(&r).last().unwrap().1,
        "/v1/namespaces/t_acme__orders/schema"
    );

    let mut dead = write("acme", "orders", ROWS);
    dead.meta.dead_letter = Some(DeadLetterReason::NoOutcome);
    let mut refused = write("acme", "orders", ROWS);
    refused.meta.status = Some(400);
    let query = record("acme", "orders", Route::Query, "q", "{}");
    let before = sent(&r).len();
    for rec in [dead, refused, query] {
        let v = r.applier.apply(&rec, &ns("orders")).await;
        assert_eq!(v, Verdict::Failed(Failure::NotAppliable), "{rec:?}");
    }
    assert_eq!(sent(&r).len(), before);
}

#[test]
fn resolve_errors_map_to_failures() {
    use tpx_core::Unavailable;
    assert_eq!(
        resolve_failure(ResolveError::InvalidGrant(GrantDefect::MissingCredential)),
        Failure::InvalidGrant(GrantDefect::MissingCredential)
    );
    assert_eq!(
        resolve_failure(ResolveError::Unavailable(Unavailable::DeadlineExceeded)),
        Failure::ResolverUnavailable
    );
}

/// P15-AC8: debug output never shows the key, the key name or a context
/// value, nor an identity header's value.
#[tokio::test]
async fn p15_ac8_debug_shows_no_key_name_or_context() {
    let r = rig_identity(
        HeaderIdentity::new()
            .with("authorization", "Bearer service-jwt")
            .tenant_as("x-tenant"),
        |_| {},
        no_claims(),
    );
    let mut text = format!("{:?}", r.applier);
    let _ = write!(
        text,
        "{:?}",
        HeaderIdentity::new().with("authorization", "Bearer service-jwt")
    );
    let _ = write!(
        text,
        "{:?}",
        crate::Request {
            method: "POST",
            url: "http://tp/v2/namespaces/t".into(),
            api_key: tpx_core::SecretString::new(KEY.to_owned()),
            content_type: None,
            body: bytes::Bytes::from_static(br#"{"encryption":{"key_name":"arn:aws:kms:x"}}"#),
        }
    );
    // turbopuffer's error echoes the key name and a context value.
    r.transport().script.lock().unwrap().push_back(Ok(crate::Reply {
        status: 400,
        retry_after: None,
        body: bytes::Bytes::from_static(
            br#"{"error":"key arn:aws:kms:local:000000000000:key/ctxv-secret for ctxv-secret denied"}"#,
        ),
    }));
    let v = r
        .applier
        .apply(&write("ctxv-secret", "orders", ROWS), &ns("orders"))
        .await;
    assert!(
        matches!(&v, Verdict::Failed(Failure::Rejected { error, .. }) if error.contains("[redacted]")),
        "{v:?}"
    );
    let _ = write!(text, "{v:?}");
    for t in ["acme", "nokms-acme", "refuse-acme"] {
        let v = r
            .applier
            .apply(&write(t, "orders", ROWS), &ns("orders"))
            .await;
        let _ = write!(text, "{v:?}");
    }
    for secret in [KEY, "arn:aws", "service-jwt", "ctxv-secret", "\"tenant\""] {
        assert!(!text.contains(secret), "{secret} in {text}");
    }
    assert!(
        text.contains("Applied") && text.contains("PermissionDenied"),
        "{text}"
    );
}

#[tokio::test]
async fn identity_headers_cannot_shadow_the_appliers_own() {
    let r = rig_identity(
        HeaderIdentity::new()
            .with(":path", "/v2/namespaces/other")
            .with("X-TPX-Apply", "0")
            .tenant_as("x-tenant"),
        |_| {},
        no_claims(),
    );
    let v = r
        .applier
        .apply(&write("acme", "orders", ROWS), &ns("orders"))
        .await;
    assert!(applied(&v), "{v:?}");
    let seen = r.resolver().seen.lock().unwrap().clone();
    let headers = &seen[0].1;
    let values = |n: &str| headers.iter().filter(|(k, _)| k == n).count();
    assert_eq!(
        (values(":path"), values("x-tpx-apply")),
        (1, 1),
        "{headers:?}"
    );
    assert!(headers.contains(&(":path".into(), "/v2/namespaces/orders".into())));
}
