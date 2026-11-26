use std::collections::BTreeMap;
use std::time::Duration;

use serde_json::json;
use tpx_core::{PhysicalNamespace, Refusal, Route};

use super::*;
use crate::identity::HeaderIdentity;
use crate::testing::{
    KEY, ROWS, applied, no_claims, ns, record, rig, rig_identity, rig_with, sent, write,
};

/// P15-AC1: the write lands at the grant's physical namespace with the key
/// from the file its `secret_ref` names and the tenant's member.
#[tokio::test]
async fn p15_ac1_a_write_lands_at_the_physical_namespace_with_the_key_and_member() {
    let r = rig();
    let v = r
        .applier
        .apply(&write("acme", "orders", ROWS), &ns("orders"))
        .await;
    assert!(applied(&v), "{v:?}");
    let s = sent(&r);
    assert_eq!(s.len(), 1);
    let (method, path, auth, body) = &s[0];
    assert_eq!(
        (method.as_str(), path.as_str()),
        ("POST", "/v2/namespaces/t_acme__orders")
    );
    assert_eq!(auth, &format!("Bearer {KEY}"));
    assert_eq!(
        body["encryption"],
        json!({"mode": "customer-managed",
               "key_name": "arn:aws:kms:local:000000000000:key/acme",
               "encryption_context": {"tenant": "acme"}})
    );
    assert_eq!(
        body["upsert_rows"],
        json!([{"id":1,"v":"a"},{"id":2,"v":"b"}])
    );
    assert_eq!(r.resolver().calls(), 1);
    // Retargeted to another logical namespace of the same tenant.
    let v = r
        .applier
        .apply(&write("acme", "orders", ROWS), &ns("orders_copy"))
        .await;
    assert!(applied(&v), "{v:?}");
    assert_eq!(sent(&r)[1].1, "/v2/namespaces/t_acme__orders_copy");
}

/// P15-AC2: no key, no member; a key with no context, no context field.
#[tokio::test]
async fn p15_ac2_no_kms_inserts_nothing_and_an_empty_context_no_field() {
    let r = rig();
    for t in ["nokms-acme", "noctx-acme"] {
        let v = r
            .applier
            .apply(&write(t, "orders", ROWS), &ns("orders"))
            .await;
        assert!(applied(&v), "{t}: {v:?}");
    }
    let s = sent(&r);
    assert!(s[0].3.get("encryption").is_none(), "{:?}", s[0].3);
    assert_eq!(
        s[1].3["encryption"],
        json!({"mode": "customer-managed",
               "key_name": "arn:aws:kms:local:000000000000:key/noctx-acme"})
    );
}

/// P15-AC3: a member captured before ADR 0032 is replaced by the grant's.
#[tokio::test]
async fn p15_ac3_a_captured_member_is_replaced_by_the_grants() {
    let r = rig();
    let old = r#"{"encryption":{"mode":"customer-managed","key_name":"arn:K1-old"},"upsert_rows":[{"id":1}]}"#;
    let v = r
        .applier
        .apply(&write("acme", "orders", old), &ns("orders"))
        .await;
    assert!(applied(&v), "{v:?}");
    let body = &sent(&r)[0].3;
    assert!(!body.to_string().contains("K1-old"), "{body}");
    assert_eq!(
        body["encryption"]["key_name"],
        "arn:aws:kms:local:000000000000:key/acme"
    );
}

/// P15-AC4: refusals send nothing, and each verdict says why.
#[tokio::test]
#[allow(clippy::too_many_lines)] // one case per refusal
async fn p15_ac4_refusals_send_nothing_and_name_why() {
    let r = rig();
    let cases = [
        (
            write("refuse-acme", "orders", ROWS),
            Failure::Refused(Refusal::PermissionDenied),
        ),
        (
            record("noperm-acme", "orders", Route::DeleteNamespace, "d", ""),
            Failure::NotPermitted,
        ),
        (write("region-b-acme", "orders", ROWS), Failure::NoEndpoint),
        (
            write("ref-missing--acme", "orders", ROWS),
            Failure::NoCredential,
        ),
        (
            write("acme", "unmapped-x", ROWS),
            Failure::Refused(Refusal::NotFound),
        ),
        (write("acme", "orders", "[1]"), Failure::InvalidBody),
    ];
    for (rec, want) in cases {
        let target = rec.meta.logical.clone();
        let v = r.applier.apply(&rec, &target).await;
        assert_eq!(v, Verdict::Failed(want), "{}", rec.meta.tenant.as_str());
    }
    // A copy needs the grant's copy permission even on a plain write.
    let mut copies = rig_with(
        |o| {
            o.copies = Some(BTreeMap::from([(
                PhysicalNamespace::parse("t_noperm-acme__src").unwrap(),
                ns("src"),
            )]));
        },
        no_claims(),
    );
    let copy = write(
        "noperm-acme",
        "dst",
        r#"{"copy_from_namespace":"t_noperm-acme__src"}"#,
    );
    let v = copies.applier.apply(&copy, &ns("dst")).await;
    assert_eq!(v, Verdict::Failed(Failure::NotPermitted));
    assert!(sent(&copies).is_empty());
    // The resolver answers for globex while the record is acme's.
    let other = rig_identity(
        HeaderIdentity::new().with("x-tenant", "globex"),
        |_| {},
        no_claims(),
    );
    let v = other
        .applier
        .apply(&write("acme", "orders", ROWS), &ns("orders"))
        .await;
    assert_eq!(v, Verdict::Failed(Failure::OtherTenant));
    // ... which a cross-tenant apply allows.
    copies = rig_identity(
        HeaderIdentity::new().with("x-tenant", "globex"),
        |o| o.same_tenant = false,
        no_claims(),
    );
    let v = copies
        .applier
        .apply(&write("acme", "orders", ROWS), &ns("orders"))
        .await;
    assert!(applied(&v), "{v:?}");
    assert_eq!(sent(&copies)[0].1, "/v2/namespaces/t_globex__orders");
    assert!(sent(&r).is_empty() && sent(&other).is_empty());
    let none = rig_identity(HeaderIdentity::new(), |_| {}, no_claims());
    let v = none
        .applier
        .apply(&write("acme", "orders", ROWS), &ns("orders"))
        .await;
    assert_eq!(
        v,
        Verdict::Failed(Failure::Refused(Refusal::Unauthenticated))
    );
}

/// P15-AC4: an unavailable resolver is asked again with backoff, and the
/// record fails only after the last attempt.
#[tokio::test(start_paused = true)]
async fn p15_ac4_an_unavailable_resolver_is_retried() {
    let r = rig();
    r.resolver().set_down(true);
    #[allow(clippy::disallowed_methods)] // paused test time, not the real clock
    let started = tokio::time::Instant::now();
    let v = r
        .applier
        .apply(&write("acme", "orders", ROWS), &ns("orders"))
        .await;
    assert_eq!(v, Verdict::Failed(Failure::ResolverUnavailable));
    assert_eq!(r.resolver().calls(), 3);
    assert_eq!(started.elapsed(), Duration::from_millis(10 + 20));
    assert!(sent(&r).is_empty());
    r.resolver().set_down(false);
    let v = r
        .applier
        .apply(&write("acme", "orders", ROWS), &ns("orders"))
        .await;
    assert!(applied(&v), "{v:?}");
}

/// P15-AC5: a copy is skipped unless copies are on; then its source is
/// resolved in the tenant, and another tenant's source is refused.
#[tokio::test]
#[allow(clippy::too_many_lines)] // one case per refusal
async fn p15_ac5_copies_are_skipped_unless_enabled_and_resolved_in_the_tenant() {
    let copy = r#"{"copy_from_namespace":"t_acme__src","upsert_rows":[{"id":9}]}"#;
    let r = rig();
    let v = r
        .applier
        .apply(&write("acme", "dst", copy), &ns("dst"))
        .await;
    assert_eq!(v, Verdict::Skipped(Skip::DependsOnSource));
    let async_copy = record(
        "acme",
        "dst",
        Route::AsyncCopy,
        "a",
        r#"{"source_namespace":"t_acme__src"}"#,
    );
    let v = r.applier.apply(&async_copy, &ns("dst")).await;
    assert_eq!(v, Verdict::Skipped(Skip::DependsOnSource));
    assert!(sent(&r).is_empty());

    let map = |logical: &'static str| {
        move |o: &mut Options| {
            o.copies = Some(BTreeMap::from([(
                PhysicalNamespace::parse("t_acme__src").unwrap(),
                ns(logical),
            )]));
        }
    };
    let r = rig_with(map("src"), no_claims());
    let v = r
        .applier
        .apply(&write("acme", "src", ROWS), &ns("src"))
        .await;
    assert!(applied(&v), "{v:?}");
    let v = r
        .applier
        .apply(&write("acme", "dst", copy), &ns("dst"))
        .await;
    assert!(applied(&v), "{v:?}");
    let body = &sent(&r)[1].3;
    assert_eq!(body["copy_from_namespace"], "t_acme__src");
    assert_eq!(
        body["encryption"]["key_name"],
        "arn:aws:kms:local:000000000000:key/acme"
    );
    let v = r
        .applier
        .apply(
            &write("acme", "dst", r#"{"copy_from_namespace":"t_acme__other"}"#),
            &ns("dst"),
        )
        .await;
    assert_eq!(v, Verdict::Failed(Failure::UnmappedSource));

    let foreign = rig_with(map("foreign-src"), no_claims());
    let v = foreign
        .applier
        .apply(&write("acme", "dst", copy), &ns("dst"))
        .await;
    assert_eq!(v, Verdict::Failed(Failure::OtherTenant));
    let down = rig_with(map("unmapped-src"), no_claims());
    let v = down
        .applier
        .apply(&write("acme", "dst", copy), &ns("dst"))
        .await;
    assert_eq!(v, Verdict::Failed(Failure::Refused(Refusal::NotFound)));
    assert!(sent(&foreign).is_empty() && sent(&down).is_empty());

    // A captured source of another physical name is remapped, resolved
    // with the record's identity and the target request's `:path`.
    let moved = rig_with(
        |o| {
            o.copies = Some(BTreeMap::from([(
                PhysicalNamespace::parse("t_old__src").unwrap(),
                ns("src"),
            )]));
        },
        no_claims(),
    );
    let v = moved
        .applier
        .apply(&write("acme", "src", ROWS), &ns("src"))
        .await;
    assert!(applied(&v), "{v:?}");
    let old = r#"{"copy_from_namespace":"t_old__src"}"#;
    let v = moved
        .applier
        .apply(&write("acme", "dst", old), &ns("dst"))
        .await;
    assert!(applied(&v), "{v:?}");
    assert_eq!(sent(&moved)[1].3["copy_from_namespace"], "t_acme__src");
    let seen = moved.resolver().seen.lock().unwrap().clone();
    let (logical, headers) = seen.last().unwrap();
    let get = |n: &str| {
        headers
            .iter()
            .find(|(k, _)| k == n)
            .map(|(_, v)| v.as_str())
    };
    assert_eq!(logical, "src");
    assert_eq!(get(":path"), Some("/v2/namespaces/dst"));
    assert_eq!(get("x-tenant"), Some("acme"));
    assert_eq!(get("x-tpx-apply"), Some("1"));

    // An async copy gets `dest_encryption` and its source mapped.
    let v = r.applier.apply(&async_copy, &ns("dst")).await;
    assert!(matches!(v, Verdict::Applied { .. }), "{v:?}");
    let s = sent(&r);
    let (_, path, _, body) = s.last().unwrap();
    assert_eq!(path, "/v2/namespaces/t_acme__dst/async");
    assert_eq!(body["source_namespace"], "t_acme__src");
    assert_eq!(
        body["dest_encryption"]["key_name"],
        "arn:aws:kms:local:000000000000:key/acme"
    );
    assert!(body.get("encryption").is_none());
}
