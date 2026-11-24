//! The streamed body path (P08.2): insertion, refusal, the end of the body,
//! and a body that arrives while the headers wait on a resolve.

use tpx_core::{ErrorCode, Route};

use super::tests::{replied, rig, send};
use super::{CacheResult, Metric, Outcome};
use crate::actions::{BodyStatus, HeadersStatus};
use crate::fake::FakeActions;

const ROWS: &str =
    r#"{"upsert_rows":[{"id":1,"v":[0.5,1.5]}],"distance_metric":"cosine_distance"}"#;

/// The member the mock resolver's full grant gets for tenant `t`.
fn member(t: &str) -> String {
    format!(
        r#""encryption":{{"mode":"customer-managed","key_name":"arn:aws:kms:local:000000000000:key/{t}","encryption_context":{{"tenant":"{t}"}}}}"#
    )
}

fn write(tenant: &str) -> FakeActions {
    FakeActions::request(
        "POST",
        "/v2/namespaces/orders",
        &[("x-tenant", tenant), ("content-length", "75")],
    )
}

/// Warm the cache for `tenant` so the next write decides on the worker.
async fn warm(rig: &super::tests::Rig<tpx_testkit::FakeResolver>, tenant: &str) {
    send(rig, &mut write(tenant)).await;
}

/// Send `body` split into `cuts` events after warm headers; returns the
/// forwarded body and the last status.
fn stream(
    rig: &super::tests::Rig<tpx_testkit::FakeResolver>,
    a: &mut FakeActions,
    events: &[&[&[u8]]],
) -> BodyStatus {
    let mut f = rig.brain.filter();
    assert_eq!(f.on_request_headers(a, false), HeadersStatus::Continue);
    let mut last = BodyStatus::Continue;
    for (i, e) in events.iter().enumerate() {
        last = a.body(&mut f, e, i + 1 == events.len());
        if last == BodyStatus::Stop {
            break;
        }
    }
    last
}

#[tokio::test]
async fn the_member_goes_in_first_and_the_rows_pass_unchanged_at_every_split() {
    let rig = rig();
    warm(&rig, "acme").await;
    let want = format!("{{{},{}", member("acme"), &ROWS[1..]);
    let b = ROWS.as_bytes();
    for cut in 0..=b.len() {
        let mut a = write("acme");
        // One event of two slices, then the end of stream with no bytes.
        let status = stream(&rig, &mut a, &[&[&b[..cut], &b[cut..]], &[]]);
        assert_eq!(status, BodyStatus::Continue, "cut {cut}");
        assert_eq!(String::from_utf8_lossy(&a.forwarded), want, "cut {cut}");
        assert_eq!(a.header("content-length"), None);
        assert_eq!(a.local_reply, None);
    }
    // Split across events too.
    for cut in 1..b.len() {
        let mut a = write("acme");
        stream(&rig, &mut a, &[&[&b[..cut]], &[&b[cut..]]]);
        assert_eq!(String::from_utf8(a.forwarded).unwrap(), want, "cut {cut}");
    }
}

#[tokio::test]
async fn without_kms_the_body_is_untouched_and_never_copied() {
    let rig = rig();
    warm(&rig, "nokms-acme").await;
    let b = ROWS.as_bytes();
    let mut a = write("nokms-acme");
    stream(&rig, &mut a, &[&[&b[..10]], &[&b[10..40], &b[40..]]]);
    assert_eq!(a.forwarded, b);
    assert_eq!(a.replaced, 0, "no event was copied");
    assert_eq!(a.header("content-length"), None);
}

#[tokio::test]
async fn an_empty_context_has_no_context_field() {
    let rig = rig();
    warm(&rig, "noctx-acme").await;
    let mut a = write("noctx-acme");
    stream(&rig, &mut a, &[&[b"{}"]]);
    assert_eq!(
        String::from_utf8(a.forwarded).unwrap(),
        r#"{"encryption":{"mode":"customer-managed","key_name":"arn:aws:kms:local:000000000000:key/noctx-acme"}}"#
    );
}

#[tokio::test]
async fn a_client_encryption_is_400_for_every_grant_case() {
    let rig = rig();
    let body = br#"{"upsert_rows":[],"encryption":{"mode":"default"}}"#;
    for tenant in ["acme", "noctx-acme", "nokms-acme"] {
        warm(&rig, tenant).await;
        let mut a = write(tenant);
        let status = stream(&rig, &mut a, &[&[&body[..18]], &[&body[18..]]]);
        assert_eq!(status, BodyStatus::Stop, "{tenant}");
        assert_eq!(replied(&a), Some(400), "{tenant}");
        assert!(
            a.local_reply
                .unwrap()
                .body
                .contains("encryption_is_managed"),
            "{tenant}"
        );
        assert_eq!(
            a.metrics.last(),
            Some(&Metric::BodyRefused(ErrorCode::EncryptionIsManaged))
        );
        // The first event went out before the key was seen; the second,
        // holding it, did not.
        let sent = String::from_utf8_lossy(&a.forwarded);
        assert!(sent.ends_with(r#""upsert_rows":[],"#), "{tenant}: {sent}");
        assert!(!sent.contains(r#""mode":"default""#), "{tenant}");
    }
}

#[tokio::test]
async fn an_empty_cut_short_or_non_object_body_is_400() {
    let rig = rig();
    warm(&rig, "acme").await;
    // No body at all.
    let mut a = write("acme");
    let mut f = rig.brain.filter();
    assert_eq!(f.on_request_headers(&mut a, true), HeadersStatus::Stop);
    assert_eq!(replied(&a), Some(400));
    assert_eq!(
        a.metrics,
        [Metric::Request {
            route: Some(Route::Write),
            outcome: Outcome::Replied(ErrorCode::InvalidBody)
        }]
    );
    for body in [&b"{\"upsert_rows\":["[..], b"[1]", b"{} x"] {
        let mut a = write("acme");
        assert_eq!(stream(&rig, &mut a, &[&[body]]), BodyStatus::Stop);
        assert_eq!(replied(&a), Some(400));
        assert!(a.local_reply.unwrap().body.contains("invalid_body"));
    }
}

#[tokio::test]
async fn trailers_end_the_body() {
    let rig = rig();
    warm(&rig, "acme").await;
    let mut a = write("acme");
    let mut f = rig.brain.filter();
    f.on_request_headers(&mut a, false);
    assert_eq!(a.body(&mut f, &[b"{\"a\":"], false), BodyStatus::Continue);
    assert_eq!(f.on_request_trailers(&mut a), HeadersStatus::Stop);
    assert_eq!(replied(&a), Some(400));

    let mut a = write("acme");
    let mut f = rig.brain.filter();
    f.on_request_headers(&mut a, false);
    a.body(&mut f, &[b"{\"a\":1}"], false);
    assert_eq!(f.on_request_trailers(&mut a), HeadersStatus::Continue);
    assert_eq!(a.local_reply, None);
}

#[tokio::test]
async fn a_body_held_during_a_miss_is_scanned_on_resume() {
    let rig = rig();
    let mut a = write("acme");
    let mut f = rig.brain.filter();
    assert_eq!(f.on_request_headers(&mut a, false), HeadersStatus::Stop);
    let b = ROWS.as_bytes();
    assert_eq!(a.body(&mut f, &[&b[..5]], false), BodyStatus::Watermark);
    assert_eq!(a.body(&mut f, &[&b[5..]], true), BodyStatus::Watermark);
    assert!(a.forwarded.is_empty(), "nothing left during the pause");
    rig.spawner.run().await;
    f.on_scheduled(&mut a);
    assert_eq!(a.continued, 1);
    assert_eq!(
        String::from_utf8(a.forwarded).unwrap(),
        format!("{{{},{}", member("acme"), &ROWS[1..])
    );
    assert_eq!(
        a.metrics.last(),
        Some(&Metric::Request {
            route: Some(Route::Write),
            outcome: Outcome::Routed(CacheResult::Miss)
        })
    );

    // A violation in the held body is the resumed callback's last call.
    let mut a = FakeActions::request("POST", "/v2/namespaces/orders/async", &[("x-tenant", "b2")]);
    let mut f = rig.brain.filter();
    f.on_request_headers(&mut a, false);
    a.body(&mut f, &[br#"{"encryption":1}"#], true);
    rig.spawner.run().await;
    f.on_scheduled(&mut a);
    assert_eq!(replied(&a), Some(400));
    assert_eq!(a.continued, 0);
    assert!(a.forwarded.is_empty());
}

/// P08-AC7: a compressed write is refused before the cache is asked.
#[tokio::test]
async fn p08_ac7_a_compressed_write_is_415_and_identity_is_not_compressed() {
    let rig = rig();
    for (path, encoding) in [
        ("/v2/namespaces/orders", "gzip"),
        ("/v2/namespaces/orders/async", "br"),
        ("/v2/namespaces/orders", "identity, gzip"),
    ] {
        let mut a = FakeActions::request(
            "POST",
            path,
            &[("x-tenant", "acme"), ("content-encoding", encoding)],
        );
        let mut f = rig.brain.filter();
        assert_eq!(f.on_request_headers(&mut a, false), HeadersStatus::Stop);
        assert_eq!(replied(&a), Some(415), "{encoding}");
        assert!(
            a.local_reply
                .unwrap()
                .body
                .contains("compressed_body_not_supported")
        );
    }
    let mut a = FakeActions::request(
        "POST",
        "/v2/namespaces/orders",
        &[
            ("x-tenant", "acme"),
            ("content-encoding", "identity"),
            ("content-encoding", "gzip"),
        ],
    );
    rig.brain.filter().on_request_headers(&mut a, false);
    assert_eq!(replied(&a), Some(415), "a second value counts");
    assert_eq!(rig.spawner.pending(), 0, "no resolve");
    // `identity` is no compression, and a query's encoding is not ours.
    for (path, encoding) in [
        ("/v2/namespaces/orders", "Identity"),
        ("/v2/namespaces/orders/query", "gzip"),
    ] {
        let mut a = FakeActions::request(
            "POST",
            path,
            &[("x-tenant", "acme"), ("content-encoding", encoding)],
        );
        rig.brain.filter().on_request_headers(&mut a, false);
        assert_eq!(a.local_reply, None, "{path} {encoding}");
    }
}

#[tokio::test]
async fn content_length_goes_only_on_scanned_routes() {
    let rig = rig();
    warm(&rig, "acme").await;
    let mut a = write("acme");
    rig.brain.filter().on_request_headers(&mut a, false);
    assert_eq!(a.header("content-length"), None);
    let mut q = FakeActions::request(
        "POST",
        "/v2/namespaces/orders/query",
        &[("x-tenant", "acme"), ("content-length", "2")],
    );
    send(&rig, &mut q).await;
    assert_eq!(q.header("content-length"), Some("2"));
}
