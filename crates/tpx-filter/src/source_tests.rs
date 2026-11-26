//! Copy, branch and async copy sources (P08.3): mapped through the same
//! tenant's grants, refused outside it, resolved off the worker on a miss.

use tpx_core::ErrorCode;

use super::tests::{Rig, replied, rig, send};
use crate::actions::{BodyStatus, HeadersStatus};
use crate::fake::FakeActions;
use crate::{Filter, Metric};
use tpx_testkit::FakeResolver;

fn write(tenant: &str, path: &str) -> FakeActions {
    FakeActions::request("POST", path, &[("x-tenant", tenant)])
}

/// A filter past warm headers for `tenant`'s `dst`.
async fn routed(
    rig: &Rig<FakeResolver>,
    tenant: &str,
    path: &str,
) -> (Filter<FakeResolver>, FakeActions) {
    send(rig, &mut write(tenant, path)).await;
    let mut a = write(tenant, path);
    let mut f = rig.brain.filter();
    assert_eq!(f.on_request_headers(&mut a, false), HeadersStatus::Continue);
    (f, a)
}

/// Play `events`, finishing each source resolve as it is asked for.
async fn play(
    rig: &Rig<FakeResolver>,
    f: &mut Filter<FakeResolver>,
    a: &mut FakeActions,
    events: &[&[u8]],
) -> usize {
    let mut waits = 0;
    for (i, e) in events.iter().enumerate() {
        let status = a.body(f, &[e], i + 1 == events.len());
        if status == BodyStatus::Stop {
            return waits;
        }
    }
    while rig.spawner.pending() > 0 {
        rig.spawner.run().await;
        waits += 1;
        f.on_scheduled(a);
    }
    waits
}

/// P08-AC5: the source is the tenant's own physical namespace and
/// `source_api_key` never reaches upstream.
#[tokio::test]
async fn p08_ac5_a_copy_source_maps_to_the_tenants_namespace_at_every_split() {
    let body = br#"{"copy_from_namespace":{"source_namespace":"orders","source_api_key":"stolen-key"},"upsert_rows":[]}"#;
    let want =
        r#"{"copy_from_namespace":{"source_namespace":"t_nokms-acme__orders"},"upsert_rows":[]}"#;
    for cut in 0..=body.len() {
        // A fresh rig each time, so the source misses and is resolved.
        let rig = rig();
        let (mut f, mut a) = routed(&rig, "nokms-acme", "/v2/namespaces/dst").await;
        let waits = play(&rig, &mut f, &mut a, &[&body[..cut], &body[cut..]]).await;
        assert_eq!(waits, 1, "cut {cut}");
        assert_eq!(a.local_reply, None, "cut {cut}");
        assert_eq!(String::from_utf8_lossy(&a.forwarded), want, "cut {cut}");
        assert_eq!(a.continued, 1, "cut {cut}");
        // The source resolve counts its wait and its outcome (P18-AC6).
        assert!(
            matches!(
                a.metrics.as_slice(),
                [
                    ..,
                    Metric::ResolverLatency(_),
                    Metric::ResolverOutcome("ok")
                ]
            ),
            "cut {cut}: {:?}",
            a.metrics
        );
    }
    // Cached now: the same source maps on the worker. A source is
    // resolved for the write's route class (ADR 0034), so a write warms it.
    let rig = rig();
    send(&rig, &mut write("nokms-acme", "/v2/namespaces/orders")).await;
    let (mut f, mut a) = routed(&rig, "nokms-acme", "/v2/namespaces/dst").await;
    assert_eq!(play(&rig, &mut f, &mut a, &[body]).await, 0);
    assert_eq!(String::from_utf8_lossy(&a.forwarded), want);
}

#[tokio::test]
async fn branch_and_async_copy_sources_map_and_each_miss_waits_once() {
    let rig = rig();
    let body = br#"{"branch_from_namespace":"a","copy_from_namespace":"b"}"#;
    let (mut f, mut a) = routed(&rig, "nokms-acme", "/v2/namespaces/dst").await;
    assert_eq!(
        play(
            &rig,
            &mut f,
            &mut a,
            &[&body[..20], &body[20..40], &body[40..]]
        )
        .await,
        2
    );
    assert_eq!(
        String::from_utf8_lossy(&a.forwarded),
        r#"{"branch_from_namespace":"t_nokms-acme__a","copy_from_namespace":"t_nokms-acme__b"}"#
    );
}

/// An async copy's body is a `CopyFromNamespaceRequest`: the source is the
/// top-level `source_namespace` and the destination key `dest_encryption`.
#[tokio::test]
async fn an_async_copy_maps_its_source_and_gets_dest_encryption() {
    let rig = rig();
    let (mut f, mut a) = routed(&rig, "acme", "/v2/namespaces/dst/async").await;
    let body = br#"{"source_namespace":"a","source_region":"aws-us-east-1"}"#;
    assert_eq!(play(&rig, &mut f, &mut a, &[body]).await, 1);
    assert_eq!(
        String::from_utf8_lossy(&a.forwarded),
        r#"{"dest_encryption":{"mode":"customer-managed","key_name":"arn:aws:kms:local:000000000000:key/acme","encryption_context":{"tenant":"acme"}},"source_namespace":"t_acme__a","source_region":"aws-us-east-1"}"#
    );
    for (body, status, code) in [
        (
            &br#"{"source_namespace":"a","dest_encryption":{"mode":"default"}}"#[..],
            400,
            "encryption_is_managed",
        ),
        (
            br#"{"encryption":{"mode":"default"},"source_namespace":"a"}"#,
            400,
            "encryption_is_managed",
        ),
        (
            br#"{"source_namespace":"a","source_api_key":"k"}"#,
            403,
            "source_not_permitted",
        ),
        (
            br#"{"source_namespace":"foreign-a"}"#,
            403,
            "source_not_permitted",
        ),
        (
            br#"{"copy_from_namespace":"foreign-a"}"#,
            403,
            "source_not_permitted",
        ),
    ] {
        let (mut f, mut a) = routed(&rig, "nokms-acme", "/v2/namespaces/dst/async").await;
        play(&rig, &mut f, &mut a, &[body]).await;
        assert_eq!(
            replied(&a),
            Some(status),
            "{}",
            String::from_utf8_lossy(body)
        );
        assert!(a.local_reply.unwrap().body.contains(code), "{code}");
    }
}

#[tokio::test]
async fn a_body_that_arrives_while_a_source_resolves_is_held_then_scanned() {
    let rig = rig();
    let (mut f, mut a) = routed(&rig, "nokms-acme", "/v2/namespaces/dst").await;
    assert_eq!(
        a.body(&mut f, &[br#"{"copy_from_namespace":"a","#], false),
        BodyStatus::Watermark
    );
    assert_eq!(
        a.body(&mut f, &[br#""encryption":1"#], false),
        BodyStatus::Watermark
    );
    assert_eq!(a.body(&mut f, &[b"}"], true), BodyStatus::Watermark);
    assert_eq!(f.on_request_trailers(&mut a), HeadersStatus::Stop);
    assert_eq!(a.forwarded, b"", "nothing left while the source resolves");
    rig.spawner.run().await;
    f.on_scheduled(&mut a);
    // The forbidden key behind the source is still found.
    assert_eq!(replied(&a), Some(400));
    assert_eq!(a.continued, 0);
    assert_eq!(
        a.metrics.last(),
        Some(&Metric::BodyRefused(ErrorCode::EncryptionIsManaged))
    );
}

#[tokio::test]
async fn sources_outside_the_tenant_are_403_source_not_permitted() {
    for source in ["foreign-x", "unmapped-x", "a/b", ".."] {
        let rig = rig();
        let (mut f, mut a) = routed(&rig, "acme", "/v2/namespaces/dst").await;
        let body = format!(r#"{{"copy_from_namespace":"{source}"}}"#);
        play(&rig, &mut f, &mut a, &[body.as_bytes()]).await;
        assert_eq!(replied(&a), Some(403), "{source}");
        assert!(
            a.local_reply.unwrap().body.contains("source_not_permitted"),
            "{source}"
        );
        assert!(
            !String::from_utf8_lossy(&a.forwarded).contains("copy_from"),
            "{source}"
        );
    }
}

#[tokio::test]
async fn a_source_without_permission_or_with_the_resolver_down_is_refused() {
    let rig = rig();
    let (mut f, mut a) = routed(&rig, "noperm-acme", "/v2/namespaces/dst").await;
    play(&rig, &mut f, &mut a, &[br#"{"branch_from_namespace":"a"}"#]).await;
    assert_eq!(replied(&a), Some(403));
    assert!(
        a.local_reply
            .unwrap()
            .body
            .contains("operation_not_permitted")
    );
    // A null source names none and needs no permission.
    let (mut f, mut a) = routed(&rig, "noperm-acme", "/v2/namespaces/dst").await;
    play(&rig, &mut f, &mut a, &[br#"{"copy_from_namespace":null}"#]).await;
    assert_eq!(a.local_reply, None);

    let (mut f, mut a) = routed(&rig, "acme", "/v2/namespaces/dst").await;
    play(
        &rig,
        &mut f,
        &mut a,
        &[br#"{"copy_from_namespace":"down-x"}"#],
    )
    .await;
    assert_eq!(replied(&a), Some(503));

    // A resolve dropped unanswered is unavailability too.
    let (mut f, mut a) = routed(&rig, "acme", "/v2/namespaces/dst").await;
    a.body(&mut f, &[br#"{"copy_from_namespace":"zz"}"#], true);
    rig.spawner.drop_all();
    f.on_scheduled(&mut a);
    assert_eq!(replied(&a), Some(503));
}

/// An async copy can arrive on the write route: its spellings are mapped
/// or refused there too.
#[tokio::test]
async fn the_write_route_maps_and_refuses_the_async_copy_spellings() {
    let rig = rig();
    let (mut f, mut a) = routed(&rig, "nokms-acme", "/v2/namespaces/dst").await;
    play(&rig, &mut f, &mut a, &[br#"{"source_namespace":"a"}"#]).await;
    assert_eq!(
        String::from_utf8_lossy(&a.forwarded),
        r#"{"source_namespace":"t_nokms-acme__a"}"#
    );
    for (body, status) in [
        (&br#"{"dest_encryption":{"mode":"default"}}"#[..], 400),
        (br#"{"source_namespace":"a","source_api_key":"k"}"#, 403),
        (br#"{"source_namespace":"foreign-a"}"#, 403),
    ] {
        let (mut f, mut a) = routed(&rig, "nokms-acme", "/v2/namespaces/dst").await;
        play(&rig, &mut f, &mut a, &[body]).await;
        assert_eq!(
            replied(&a),
            Some(status),
            "{}",
            String::from_utf8_lossy(body)
        );
    }
}

/// A foreign grant already in the cache is refused on the worker, without
/// a resolve.
#[tokio::test]
async fn a_cached_foreign_source_is_403_without_a_resolve() {
    let rig = rig();
    // The first copy resolves `foreign-x` and caches its grant.
    let (mut f, mut a) = routed(&rig, "acme", "/v2/namespaces/dst").await;
    play(
        &rig,
        &mut f,
        &mut a,
        &[br#"{"copy_from_namespace":"foreign-x"}"#],
    )
    .await;
    assert_eq!(replied(&a), Some(403));
    let (mut f, mut a) = routed(&rig, "acme", "/v2/namespaces/dst").await;
    let waits = play(
        &rig,
        &mut f,
        &mut a,
        &[br#"{"copy_from_namespace":"foreign-x"}"#],
    )
    .await;
    assert_eq!(waits, 0, "the cached grant answers on the worker");
    assert_eq!(replied(&a), Some(403));
    assert!(a.local_reply.unwrap().body.contains("source_not_permitted"));
}
