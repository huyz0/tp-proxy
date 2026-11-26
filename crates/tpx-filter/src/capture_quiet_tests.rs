//! A silent bridge after admission (P16-AC6).

use std::time::Duration;

use crate::Ack;
use crate::actions::{BodyStatus, CaptureEvent, CaptureMetric, HeadersStatus};
use crate::capture::tests::{ACK_TIMEOUT, admitting, capture_rig, captures};
use crate::filter::tests::replied;

const TICK: Duration = Duration::from_secs(1);
/// Just short of the ack timeout.
const ALMOST: Duration = Duration::from_secs(ACK_TIMEOUT.as_secs() - 1);

/// P16-AC6: a 2xx held for an acknowledgement that never comes goes on
/// after the ack timeout, counted lost, and the stream is reset.
#[tokio::test]
async fn p16_ac6_a_held_answer_goes_on_when_the_bridge_falls_silent() {
    let rig = capture_rig(1 << 20);
    let (mut a, mut f) = admitting(&rig, 2).await;
    f.on_capture(&mut a, 1, CaptureEvent::Headers(200));
    a.body(&mut f, &[b"{}"], true);
    a.respond(200, &[], b"{}");
    assert_eq!(f.on_response_headers(&mut a, false), HeadersStatus::Stop);
    assert_eq!(quiet_timers(&rig), 1, "the wait set its timer");
    rig.clock.advance(ALMOST);
    f.on_scheduled(&mut a);
    assert_eq!(a.encoding_continued, 0, "still waiting");
    rig.clock.advance(TICK);
    f.on_scheduled(&mut a);
    assert_eq!(a.encoding_continued, 1);
    assert_eq!(a.capture.resets, [1]);
    assert_eq!(captures(&a), [CaptureMetric::Admitted, CaptureMetric::Lost]);
    // A late ack on the reset stream changes nothing.
    f.on_capture(
        &mut a,
        1,
        CaptureEvent::Done {
            ack: Some(Ack::Spooled),
        },
    );
    assert_eq!(a.encoding_continued, 1);
}

/// P16-AC6: a body held for the window, with no read report for the ack
/// timeout, is given up upstream with 503; each report starts the clock
/// again.
#[tokio::test]
async fn p16_ac6_a_body_held_for_a_silent_bridge_is_given_up() {
    let rig = capture_rig(1 << 20);
    let (mut a, mut f) = admitting(&rig, 20).await;
    f.on_capture(&mut a, 1, CaptureEvent::Headers(200));
    a.body(&mut f, &[b"{\"k\":\"012345"], false);
    assert_eq!(a.body(&mut f, &[b"6789"], false), BodyStatus::Watermark);
    assert_eq!(quiet_timers(&rig), 1, "the hold set its timer");
    rig.clock.advance(ALMOST);
    // A read that leaves the body over the window: heard from, still held.
    f.on_capture(&mut a, 1, CaptureEvent::Read(1));
    rig.clock.advance(TICK * 2);
    f.on_scheduled(&mut a);
    assert_eq!(replied(&a), None, "the read started the clock again");
    rig.clock.advance(ACK_TIMEOUT);
    f.on_scheduled(&mut a);
    assert_eq!(replied(&a), Some(503));
    assert_eq!(a.capture.resets, [1]);
}

/// Waiting on turbopuffer is not waiting on the bridge: an admitted write
/// whose body is all sent and read is not given up however long its
/// answer takes.
#[tokio::test]
async fn a_slow_upstream_is_not_a_silent_bridge() {
    let rig = capture_rig(1 << 20);
    let (mut a, mut f) = admitting(&rig, 2).await;
    f.on_capture(&mut a, 1, CaptureEvent::Headers(200));
    a.body(&mut f, &[b"{}"], true);
    rig.clock.advance(ACK_TIMEOUT * 4);
    f.on_scheduled(&mut a);
    assert_eq!(replied(&a), None);
    assert!(a.capture.resets.is_empty());
}

fn quiet_timers(rig: &crate::filter::tests::Rig<tpx_testkit::FakeResolver>) -> usize {
    rig.spawner
        .timers()
        .iter()
        .filter(|d| **d == ACK_TIMEOUT)
        .count()
}

/// A body held and released chunk by chunk for the window sets one
/// quiet-bridge timer, not one per hold, and that timer is the one that
/// gives up on a silent bridge.
#[tokio::test]
async fn a_window_held_chunk_by_chunk_sets_one_timer() {
    let rig = capture_rig(1 << 20);
    let (mut a, mut f) = admitting(&rig, 200).await;
    f.on_capture(&mut a, 1, CaptureEvent::Headers(200));
    let chunk = b"012345678";
    a.body(&mut f, &[b"{\"k\":\"0"], false);
    let (mut given, mut holds) = (7, 0);
    for _ in 0..10 {
        // A chunk over the window is held until the bridge reports it all
        // read, a second later.
        let held = a.body(&mut f, &[chunk], false) != BodyStatus::Continue;
        given += chunk.len() as u64;
        rig.clock.advance(TICK);
        if held {
            holds += 1;
            f.on_capture(&mut a, 1, CaptureEvent::Read(given));
        }
    }
    assert!(holds >= 5, "the window held the body {holds} times");
    assert_eq!(quiet_timers(&rig), 1, "{:?}", rig.spawner.timers());
    // Held once more, then silent. The timer set at the first hold fires
    // first and sets one for this hold, which gives up.
    while a.body(&mut f, &[chunk], false) == BodyStatus::Continue {}
    rig.clock.advance(ALMOST);
    rig.spawner.fire_timers();
    f.on_scheduled(&mut a);
    assert_eq!(replied(&a), None);
    assert_eq!(quiet_timers(&rig), 0);
    assert_eq!(rig.spawner.timers(), [TICK], "the rest of the last wait");
    rig.clock.advance(TICK);
    rig.spawner.fire_timers();
    f.on_scheduled(&mut a);
    assert_eq!(replied(&a), Some(503));
    assert_eq!(a.capture.resets, [1]);
}
