//! The capture state machine: the window, the budget, and how capture
//! meets the rest of the filter.

use std::time::Duration;

use super::tests::{admitting, capture_rig, captures, warm, write};
use crate::Ack;
use crate::actions::{BodyStatus, CaptureEvent, CaptureMetric, HeadersStatus};
use crate::fake::FakeActions;
use crate::filter::tests::replied;

#[tokio::test]
async fn the_window_holds_the_body_until_the_bridge_reads() {
    let rig = capture_rig(1 << 20);
    let (mut a, mut f) = admitting(&rig, 20).await;
    f.on_capture(&mut a, 1, CaptureEvent::Headers(200));
    assert_eq!(
        a.body(&mut f, &[b"{\"k\":\"012345"], false),
        BodyStatus::Continue
    );
    // 12 sent, none read: over the window of 8.
    assert_eq!(a.body(&mut f, &[b"6789\"}"], false), BodyStatus::Watermark);
    assert_eq!(f.on_request_trailers(&mut a), HeadersStatus::Stop);
    f.on_capture(&mut a, 1, CaptureEvent::Read(2));
    assert_eq!(a.continued, 1, "still over");
    // A stale read changes nothing.
    f.on_capture(&mut a, 1, CaptureEvent::Read(1));
    f.on_capture(&mut a, 1, CaptureEvent::Read(4));
    assert_eq!(a.continued, 2);
    assert_eq!(a.forwarded, b"{\"k\":\"0123456789\"}");
    assert_eq!(a.capture.body, a.forwarded);
    // Late headers on an admitted stream change nothing.
    f.on_capture(&mut a, 1, CaptureEvent::Headers(200));
    assert_eq!(a.continued, 2);
}

#[tokio::test]
async fn a_body_held_on_a_miss_goes_to_the_bridge_once_admitted() {
    let rig = capture_rig(1 << 20);
    let mut a = write("nokms-acme", 2);
    let mut f = rig.brain.filter();
    assert_eq!(f.on_request_headers(&mut a, false), HeadersStatus::Stop);
    assert_eq!(a.body(&mut f, &[b"{}"], true), BodyStatus::Watermark);
    rig.spawner.run().await;
    f.on_scheduled(&mut a);
    assert_eq!(a.capture.open, Some(1));
    assert_eq!(a.continued, 0, "held for admission");
    f.on_capture(&mut a, 1, CaptureEvent::Headers(200));
    assert_eq!(
        (a.forwarded.as_slice(), a.capture.body.as_slice()),
        (&b"{}"[..], &b"{}"[..])
    );
}

#[tokio::test]
async fn a_bodyless_delete_still_waits_for_the_ack() {
    let rig = capture_rig(1 << 20);
    warm(&rig, "nokms-acme").await;
    let mut a = FakeActions::request(
        "DELETE",
        "/v2/namespaces/orders",
        &[("x-tenant", "nokms-acme"), ("x-request-id", "r2")],
    );
    let mut f = rig.brain.filter();
    assert_eq!(f.on_request_headers(&mut a, true), HeadersStatus::Stop);
    assert_eq!(a.capture.header(":method"), Some(&b"DELETE"[..]));
    f.on_capture(&mut a, 1, CaptureEvent::Headers(200));
    assert_eq!(a.continued, 1);
    assert!(a.capture.body.is_empty());
    a.respond(202, &[], b"");
    assert_eq!(f.on_response_headers(&mut a, true), HeadersStatus::Stop);
    f.on_capture(
        &mut a,
        1,
        CaptureEvent::Done {
            ack: Some(Ack::Spooled),
        },
    );
    assert_eq!(a.encoding_continued, 1);
}

#[tokio::test]
async fn writes_over_the_budget_wait_at_their_headers_in_order() {
    let rig = capture_rig(10);
    let (mut a, mut f) = admitting(&rig, 6).await;
    f.on_capture(&mut a, 1, CaptureEvent::Headers(200));
    // 6 + 6 does not fit in 10: the second waits for the first's stream.
    let mut b = write("nokms-acme", 6);
    let mut g = rig.brain.filter();
    assert_eq!(g.on_request_headers(&mut b, false), HeadersStatus::Stop);
    assert!(b.capture.started.is_empty());
    assert_eq!(captures(&b), [CaptureMetric::Queued]);
    assert_eq!(b.body(&mut g, &[b"{}"], false), BodyStatus::Watermark);
    // A wake with no room changes nothing.
    g.on_scheduled(&mut b);
    assert!(b.capture.started.is_empty());
    let before = b.resumes();
    a.body(&mut f, &[b"{\"a\":1}"], true);
    a.respond(200, &[], b"{}");
    f.on_response_headers(&mut a, false);
    f.on_capture(
        &mut a,
        1,
        CaptureEvent::Done {
            ack: Some(Ack::Spooled),
        },
    );
    assert_eq!(b.resumes(), before + 1, "the waiter was woken");
    g.on_scheduled(&mut b);
    assert_eq!(b.capture.open, Some(1));
    drop(f);
    // A waiter whose deadline passes gives up its place.
    let mut third = write("nokms-acme", 20);
    let mut third_f = rig.brain.filter();
    assert_eq!(
        third_f.on_request_headers(&mut third, false),
        HeadersStatus::Stop
    );
    rig.clock.advance(Duration::from_secs(5));
    third_f.on_scheduled(&mut third);
    assert_eq!(replied(&third), Some(503));
    assert!(third.capture.started.is_empty());
}

/// P16-AC5: a large write takes one window of its worker's budget, not
/// its length, so while it is still sending, another tenant's write on the
/// same worker is admitted at once instead of waiting and failing with 503.
#[tokio::test]
async fn p16_ac5_a_large_write_does_not_hold_back_another_tenants() {
    let rig = capture_rig(2 * super::tests::WINDOW);
    let (mut big, mut f) = admitting(&rig, 1 << 30).await;
    f.on_capture(&mut big, 1, CaptureEvent::Headers(200));
    big.body(&mut f, &[b"{\"upsert_rows\":["], false);
    assert_eq!(crate::budget::with(|b| b.used()), super::tests::WINDOW);
    warm(&rig, "nokms-globex").await;
    let mut small = write("nokms-globex", 4);
    let mut g = rig.brain.filter();
    assert_eq!(g.on_request_headers(&mut small, false), HeadersStatus::Stop);
    assert_eq!(captures(&small), [], "admitted beside the large write");
    assert_eq!(small.capture.open, Some(1));
    drop(g);
    drop(f);
}

/// A request without a length is charged a window, as much as it may
/// have sent and unread at once.
#[tokio::test]
async fn a_request_without_a_length_is_charged_a_window() {
    let rig = capture_rig(4);
    warm(&rig, "nokms-acme").await;
    let mut a = FakeActions::request(
        "POST",
        "/v2/namespaces/orders",
        &[("x-tenant", "nokms-acme"), ("x-request-id", "r3")],
    );
    let mut f = rig.brain.filter();
    f.on_request_headers(&mut a, false);
    f.on_capture(&mut a, 1, CaptureEvent::Headers(200));
    a.body(&mut f, &[b"{\"a\":1}"], true);
    // A window charged, over the budget of 4: it went alone, and a
    // request of 1 now waits.
    assert_eq!(crate::budget::with(|b| b.used()), super::tests::WINDOW);
    let mut b = write("nokms-acme", 1);
    let mut g = rig.brain.filter();
    g.on_request_headers(&mut b, false);
    assert_eq!(captures(&b), [CaptureMetric::Queued]);
    // The filter going away releases its charge.
    f.on_stream_complete(&mut a);
    assert_eq!(a.capture.resets, [1]);
    drop(f);
    g.on_scheduled(&mut b);
    assert_eq!(b.capture.open, Some(1));
}

#[tokio::test]
async fn a_body_violation_resets_the_capture_stream() {
    let rig = capture_rig(1 << 20);
    let (mut a, mut f) = admitting(&rig, 16).await;
    f.on_capture(&mut a, 1, CaptureEvent::Headers(200));
    assert_eq!(
        a.body(&mut f, &[br#"{"encryption":1}"#], true),
        BodyStatus::Stop
    );
    assert_eq!(replied(&a), Some(400));
    assert_eq!(a.capture.resets, [1]);
    assert_eq!(a.capture.trailers, None);
}

#[tokio::test]
async fn a_capture_timer_during_a_source_resolve_keeps_it_waiting() {
    let rig = capture_rig(1 << 20);
    let (mut a, mut f) = admitting(&rig, 64).await;
    f.on_capture(&mut a, 1, CaptureEvent::Headers(200));
    let copy = br#"{"copy_from_namespace":"other","upsert_rows":[]}"#;
    assert_eq!(a.body(&mut f, &[copy], true), BodyStatus::Watermark);
    // The admission deadline's wake comes before the source's answer.
    rig.clock.advance(Duration::from_secs(5));
    f.on_scheduled(&mut a);
    assert_eq!(replied(&a), None);
    assert_eq!(a.continued, 1, "only the admission");
    rig.spawner.run().await;
    f.on_scheduled(&mut a);
    assert_eq!(a.continued, 2);
    assert_eq!(a.capture.body, a.forwarded);
    assert!(
        String::from_utf8_lossy(&a.forwarded).contains("t_nokms-acme__other"),
        "the source, mapped"
    );
}

#[tokio::test]
async fn a_refusal_after_the_deadline_is_answered_at_once() {
    let rig = capture_rig(1 << 20);
    let (mut a, mut f) = admitting(&rig, 2).await;
    rig.clock.advance(Duration::from_secs(6));
    f.on_capture(&mut a, 1, CaptureEvent::Headers(503));
    assert_eq!(replied(&a), Some(503));
    assert_eq!(captures(&a), [CaptureMetric::Unavailable]);
}

fn chunked(n: &str) -> FakeActions {
    FakeActions::request(
        "POST",
        "/v2/namespaces/orders",
        &[("x-tenant", "nokms-acme"), ("x-request-id", n)],
    )
}

/// Requests without a length are charged a window as they are admitted,
/// so any number arriving together cannot all be let in at a charge of 0.
#[tokio::test]
async fn chunked_writes_are_charged_a_window_before_they_send() {
    let rig = capture_rig(2 * super::tests::WINDOW);
    warm(&rig, "nokms-acme").await;
    let mut reqs: Vec<_> = ["a", "b", "c"]
        .map(|n| (chunked(n), rig.brain.filter()))
        .into_iter()
        .collect();
    for (acts, filter) in &mut reqs {
        filter.on_request_headers(acts, false);
    }
    let queued: Vec<_> = reqs.iter().map(|(acts, _)| captures(acts)).collect();
    assert_eq!(
        queued,
        [vec![], vec![], vec![CaptureMetric::Queued]],
        "two windows fill it"
    );
    assert_eq!(crate::budget::with(|b| b.used()), 16);
    // Past its window, a body is charged nothing more.
    let (acts, filter) = &mut reqs[0];
    filter.on_capture(acts, 1, CaptureEvent::Headers(200));
    acts.body(filter, &[b"{\"k\":\"0123\"}"], false);
    assert_eq!(crate::budget::with(|b| b.used()), 16);
}

/// Reviewed in P13: a stream that ends while the body waits on a source
/// resolve gets none of the body upstream.
#[tokio::test]
async fn a_stream_lost_during_a_source_resolve_sends_nothing_upstream() {
    let rig = capture_rig(1 << 20);
    let (mut a, mut f) = admitting(&rig, 64).await;
    let copy = br#"{"copy_from_namespace":"other","upsert_rows":[]}"#;
    assert_eq!(a.body(&mut f, &[copy], true), BodyStatus::Watermark);
    // Admitted: the scan suspends on the source, the headers stay stopped.
    f.on_capture(&mut a, 1, CaptureEvent::Headers(200));
    assert_eq!(a.continued, 0);
    f.on_capture(&mut a, 1, CaptureEvent::Reset);
    assert_eq!(replied(&a), None, "not yet: the body is held");
    rig.spawner.run().await;
    f.on_scheduled(&mut a);
    assert_eq!(replied(&a), Some(503));
    assert_eq!(a.continued, 0);
    assert!(a.forwarded.is_empty(), "turbopuffer saw nothing");
    assert_eq!(
        captures(&a),
        [CaptureMetric::Admitted, CaptureMetric::Unavailable]
    );
}
