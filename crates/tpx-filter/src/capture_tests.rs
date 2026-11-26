//! The capture state machine (ADR 0031) over `FakeActions`.

use std::time::Duration;

use tpx_testkit::FakeResolver;

use crate::actions::{BodyStatus, CaptureEvent, CaptureMetric, HeadersStatus, Metric};
use crate::fake::FakeActions;
use crate::filter::tests::{Rig, replied, rig_with, send, settings};
use crate::{Ack, Capture, Filter};

pub(super) const WINDOW: u64 = 8;
pub(super) const ACK_TIMEOUT: Duration = Duration::from_secs(15);

pub(super) fn capture_rig(budget: u64) -> Rig<FakeResolver> {
    let mut s = settings();
    s.capture = Some(Capture {
        cluster: "tpx_bridge".into(),
        admit_timeout: Duration::from_secs(5),
        max_unacked_bytes: budget,
        stream_window_bytes: WINDOW,
        ack_timeout: ACK_TIMEOUT,
    });
    rig_with(FakeResolver::new(), s)
}

/// A write for `tenant` with a body of `len` bytes to come.
pub(super) fn write(tenant: &str, len: usize) -> FakeActions {
    let len = len.to_string();
    FakeActions::request(
        "POST",
        "/v2/namespaces/orders",
        &[
            ("x-tenant", tenant),
            ("x-request-id", "r1"),
            ("content-type", "application/json"),
            ("content-length", &len),
            ("authorization", "Bearer client-token"),
            ("x-api-key", "client-key"),
        ],
    )
}

/// Warm the cache for `tenant` with a query, which captures nothing, and
/// with the resolver's answer for its mutations, which a read's answer does
/// not serve (ADR 0034), stored directly so that warming captures nothing.
pub(super) async fn warm(rig: &Rig<FakeResolver>, tenant: &str) {
    let mut a = FakeActions::request(
        "POST",
        "/v2/namespaces/orders/query",
        &[("x-tenant", tenant)],
    );
    send(rig, &mut a).await;
    assert!(a.capture.started.is_empty());
    let req = tpx_core::ResolveRequest {
        headers: vec![tpx_core::Header {
            name: "x-tenant".into(),
            value: tpx_core::SecretBytes::from(tenant.as_bytes()),
        }],
        logical_namespace: Some(tpx_core::LogicalNamespace::parse("orders").unwrap()),
        route: tpx_core::Route::Write,
        request_id: None,
    };
    let answer = tpx_testkit::resolver::prefix_plan(&req).outcome.unwrap();
    rig.brain
        .cache
        .insert(req.route, &req.headers, req.logical_namespace, answer);
}

pub(super) fn captures(a: &FakeActions) -> Vec<CaptureMetric> {
    a.metrics
        .iter()
        .filter_map(|m| match m {
            Metric::Capture(c) => Some(*c),
            _ => None,
        })
        .collect()
}

/// A warm write whose headers have been held for admission.
pub(super) async fn admitting(
    rig: &Rig<FakeResolver>,
    len: usize,
) -> (FakeActions, Filter<FakeResolver>) {
    warm(rig, "nokms-acme").await;
    let mut a = write("nokms-acme", len);
    let mut f = rig.brain.filter();
    assert_eq!(f.on_request_headers(&mut a, false), HeadersStatus::Stop);
    assert_eq!(a.capture.open, Some(1));
    (a, f)
}

/// P13-AC9: queries and routes that are not captured open no stream.
#[tokio::test]
async fn p13_ac9_queries_open_no_capture_stream() {
    let rig = capture_rig(1 << 20);
    warm(&rig, "acme").await;
    let mut a = FakeActions::request("GET", "/v1/namespaces", &[("x-tenant", "acme")]);
    let mut f = send(&rig, &mut a).await;
    assert_eq!(f.on_request_body(&mut a, true), BodyStatus::Continue);
    assert_eq!(replied(&a), None);
    assert!(a.capture.started.is_empty());
    assert!(rig.spawner.timers().is_empty());
}

#[tokio::test]
async fn a_capture_stream_carries_the_forwarded_identity_and_never_a_credential() {
    let rig = capture_rig(1 << 20);
    let (a, _f) = admitting(&rig, 2).await;
    let (cluster, headers) = &a.capture.started[0];
    assert_eq!(cluster, "tpx_bridge");
    let names: Vec<&str> = headers.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(
        names,
        [
            ":method",
            ":path",
            "content-type",
            "x-request-id",
            "x-tpx-tenant",
            "x-tpx-logical-ns",
            "x-tpx-physical-ns",
            "x-tpx-cluster",
            "x-tpx-route",
            ":authority",
            "x-tpx-capture",
        ]
    );
    let h = |n| a.capture.header(n);
    assert_eq!(
        h(":path"),
        Some(&b"/v2/namespaces/t_nokms-acme__orders"[..])
    );
    assert_eq!(h("x-tpx-route"), Some(&b"write"[..]));
    assert_eq!(h("x-tpx-capture"), Some(&b"1"[..]));
    assert_eq!(h(":authority"), Some(&b"tpx_bridge"[..]));
    for (_, v) in headers {
        assert!(!v.windows(6).any(|w| w == b"client"), "a client credential");
        assert!(!v.starts_with(b"tpuf-upstream"), "the upstream key");
    }
    assert_eq!(rig.spawner.timers(), [Duration::from_secs(5)]);
}

/// P13-AC2: the client's 2xx waits for the bridge's acknowledgement that
/// the record is spooled, and the bridge saw every byte that went upstream.
#[tokio::test]
async fn p13_ac2_the_answer_waits_for_the_spool() {
    let rig = capture_rig(1 << 20);
    let (mut a, mut f) = admitting(&rig, 7).await;
    // Held, unsent, until the bridge takes the stream.
    assert_eq!(a.body(&mut f, &[b"{\"a\""], false), BodyStatus::Watermark);
    assert!(a.forwarded.is_empty() && a.capture.body.is_empty());
    f.on_capture(&mut a, 1, CaptureEvent::Headers(200));
    assert_eq!(a.continued, 1);
    assert_eq!(a.forwarded, b"{\"a\"");
    assert_eq!(a.body(&mut f, &[b":1}"], true), BodyStatus::Continue);
    assert_eq!(a.forwarded, b"{\"a\":1}");
    assert_eq!(a.capture.body, a.forwarded);

    a.respond(200, &[], b"{}");
    assert_eq!(f.on_response_headers(&mut a, false), HeadersStatus::Stop);
    assert_eq!(a.capture.trailers, Some(200));
    assert_eq!(f.on_response_body(&mut a, true), BodyStatus::Buffer);
    assert_eq!(f.on_response_trailers(&mut a), HeadersStatus::Stop);
    assert_eq!(a.encoding_continued, 0);
    f.on_capture(&mut a, 1, CaptureEvent::Read(7));
    f.on_capture(
        &mut a,
        1,
        CaptureEvent::Done {
            ack: Some(Ack::Spooled),
        },
    );
    assert_eq!(a.encoding_continued, 1);
    assert_eq!(f.on_response_body(&mut a, true), BodyStatus::Continue);
    assert_eq!(captures(&a), [CaptureMetric::Admitted]);
    // The stream is over: nothing to reset at the end.
    f.on_stream_complete(&mut a);
    assert!(a.capture.resets.is_empty());
}

/// P13-AC10: the bridge gets the body as forwarded less the injected
/// member, so no key name reaches a record (ADR 0032), and the bytes it is
/// charged for are the bytes it is sent.
#[tokio::test]
async fn p13_ac10_the_bridge_gets_the_body_without_the_key_name() {
    let rig = capture_rig(1 << 20);
    warm(&rig, "acme").await;
    for chunks in [
        &[&br#"{"upsert_rows":[]}"#[..]][..],
        &[b"{", br#""upsert_rows""#, b":[]}"],
        &[b" {}"],
    ] {
        let body = chunks.concat();
        let mut a = write("acme", body.len());
        let mut f = rig.brain.filter();
        f.on_request_headers(&mut a, false);
        f.on_capture(&mut a, 1, CaptureEvent::Headers(200));
        for (i, c) in chunks.iter().enumerate() {
            let end = i + 1 == chunks.len();
            assert_eq!(a.body(&mut f, &[c], end), BodyStatus::Continue);
            // The bridge leaves a full window unread. Had the filter
            // counted the member as sent, the next chunk would be held.
            let read = (a.capture.body.len() as u64).saturating_sub(WINDOW);
            f.on_capture(&mut a, 1, CaptureEvent::Read(read));
        }
        assert!(a.forwarded.windows(10).any(|w| w == b"\"key_name\""));
        assert_eq!(a.capture.body, body, "{chunks:?}");
    }
}

/// P13-AC5: a refused write is not held for the bridge.
#[tokio::test]
async fn p13_ac5_a_refused_write_is_not_held_for_the_bridge() {
    let rig = capture_rig(1 << 20);
    let (mut a, mut f) = admitting(&rig, 2).await;
    f.on_capture(&mut a, 1, CaptureEvent::Headers(200));
    a.body(&mut f, &[b"{}"], true);
    a.respond(429, &[], b"slow down");
    assert_eq!(
        f.on_response_headers(&mut a, false),
        HeadersStatus::Continue
    );
    assert_eq!(a.capture.trailers, Some(429));
    assert_eq!(f.on_response_body(&mut a, true), BodyStatus::Continue);
    assert_eq!(f.on_response_trailers(&mut a), HeadersStatus::Continue);
    // The bridge ends it without an ack; nothing was lost.
    f.on_capture(&mut a, 1, CaptureEvent::Done { ack: None });
    assert_eq!(a.encoding_continued, 0);
    assert_eq!(captures(&a), [CaptureMetric::Admitted]);
}

/// P13-AC6: once the whole body is upstream, a bridge that fails cannot
/// undo the write: the client gets turbopuffer's answer, counted as lost.
#[tokio::test]
async fn p13_ac6_a_reset_after_the_upstream_answer_counts_capture_lost() {
    let rig = capture_rig(1 << 20);
    // Reset while the 2xx is held.
    let (mut a, mut f) = admitting(&rig, 2).await;
    f.on_capture(&mut a, 1, CaptureEvent::Headers(200));
    a.body(&mut f, &[b"{}"], true);
    a.respond(200, &[], b"{}");
    assert_eq!(f.on_response_headers(&mut a, false), HeadersStatus::Stop);
    f.on_capture(&mut a, 1, CaptureEvent::Reset);
    assert_eq!(a.encoding_continued, 1);
    assert_eq!(replied(&a), None);
    assert_eq!(captures(&a), [CaptureMetric::Admitted, CaptureMetric::Lost]);

    // Reset before the upstream answered, the body all sent.
    let (mut a, mut f) = admitting(&rig, 2).await;
    f.on_capture(&mut a, 1, CaptureEvent::Headers(200));
    a.body(&mut f, &[b"{}"], true);
    f.on_capture(&mut a, 1, CaptureEvent::Reset);
    assert_eq!(replied(&a), None);
    a.respond(200, &[], b"{}");
    assert_eq!(
        f.on_response_headers(&mut a, false),
        HeadersStatus::Continue
    );
    assert_eq!(a.capture.trailers, None);
    assert_eq!(captures(&a), [CaptureMetric::Admitted, CaptureMetric::Lost]);

    // A `failed` ack is a loss too.
    let (mut a, mut f) = admitting(&rig, 2).await;
    f.on_capture(&mut a, 1, CaptureEvent::Headers(200));
    a.body(&mut f, &[b"{}"], true);
    a.respond(201, &[], b"{}");
    f.on_response_headers(&mut a, false);
    f.on_capture(
        &mut a,
        1,
        CaptureEvent::Done {
            ack: Some(Ack::Failed),
        },
    );
    assert_eq!(a.encoding_continued, 1);
    assert_eq!(captures(&a), [CaptureMetric::Admitted, CaptureMetric::Lost]);
}

#[tokio::test]
async fn a_bridge_lost_mid_body_gives_the_write_up_upstream() {
    let rig = capture_rig(1 << 20);
    let (mut a, mut f) = admitting(&rig, 4).await;
    f.on_capture(&mut a, 1, CaptureEvent::Headers(200));
    a.body(&mut f, &[b"{\""], false);
    f.on_capture(&mut a, 1, CaptureEvent::Done { ack: None });
    assert_eq!(replied(&a), Some(503));
    assert!(captures(&a).ends_with(&[CaptureMetric::Unavailable]));
}

/// P13-AC3: a bridge that never takes the stream gets the client a 503
/// once the admission timeout passes, and nothing went upstream.
#[tokio::test]
async fn p13_ac3_a_stopped_bridge_refuses_writes_before_turbopuffer() {
    let rig = capture_rig(1 << 20);
    let (mut a, mut f) = admitting(&rig, 2).await;
    a.body(&mut f, &[b"{}"], true);
    // Refused: reset and retried after a backoff. The module swallows the
    // reset's own callback; a late event for the old stream is ignored.
    f.on_capture(&mut a, 1, CaptureEvent::Headers(503));
    assert_eq!(a.capture.resets, [1]);
    assert_eq!(a.capture.open, None);
    f.on_capture(&mut a, 1, CaptureEvent::Reset);
    assert_eq!(rig.spawner.timers().len(), 2, "no second retry");
    assert_eq!(rig.spawner.timers()[1..], [Duration::from_millis(20)]);
    // An early wake does nothing.
    rig.clock.advance(Duration::from_millis(10));
    f.on_scheduled(&mut a);
    assert_eq!(a.capture.started.len(), 1);
    rig.clock.advance(Duration::from_millis(10));
    f.on_scheduled(&mut a);
    assert_eq!(a.capture.open, Some(2));
    f.on_capture(&mut a, 2, CaptureEvent::Reset);
    assert_eq!(rig.spawner.timers()[2..], [Duration::from_millis(40)]);
    // Envoy cannot even open one now.
    a.capture.refuse_start = true;
    rig.clock.advance(Duration::from_millis(40));
    f.on_scheduled(&mut a);
    assert_eq!(rig.spawner.timers()[3..], [Duration::from_millis(80)]);
    rig.clock.advance(Duration::from_secs(5));
    f.on_scheduled(&mut a);
    assert_eq!(replied(&a), Some(503));
    assert_eq!(
        a.local_reply.unwrap().body,
        tpx_route::local_reply(tpx_core::ErrorCode::CaptureUnavailable).body
    );
    assert!(a.forwarded.is_empty(), "turbopuffer saw nothing");
    assert_eq!(a.continued, 0);
    assert_eq!(
        captures(&a),
        [
            CaptureMetric::Retried,
            CaptureMetric::Retried,
            CaptureMetric::Retried,
            CaptureMetric::Unavailable
        ]
    );
}

#[tokio::test]
async fn a_stream_that_never_answers_is_reset_at_the_deadline() {
    let rig = capture_rig(1 << 20);
    let (mut a, mut f) = admitting(&rig, 2).await;
    rig.clock.advance(Duration::from_secs(5));
    assert_eq!(rig.spawner.fire_timers(), 1);
    f.on_scheduled(&mut a);
    assert_eq!(a.capture.resets, [1]);
    assert_eq!(replied(&a), Some(503));
    // A late event for the stream given up is ignored.
    f.on_capture(&mut a, 1, CaptureEvent::Headers(200));
    assert_eq!(a.continued, 0);
}

/// What the hosts ask of a filter: whether it captures, and the longest
/// it may hold one message, the larger of admission and ack.
#[tokio::test]
async fn the_host_sees_whether_a_request_captures_and_its_hold_limit() {
    let rig = capture_rig(1 << 20);
    let (_a, f) = admitting(&rig, 10).await;
    assert!(f.capturing());
    assert_eq!(
        f.capture_hold_limit(),
        Some(ACK_TIMEOUT.max(Duration::from_secs(5)))
    );
    let plain = crate::filter::tests::rig();
    let f = plain.brain.filter();
    assert!(!f.capturing());
    assert_eq!(f.capture_hold_limit(), None);
}
