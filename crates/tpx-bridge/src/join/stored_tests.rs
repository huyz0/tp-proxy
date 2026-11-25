//! The join with bodies the mirror streamed to the claim-check store.

use super::*;

fn stored(id: &str) -> Payload {
    Payload::Stored(tpx_core::capture::ClaimCheck {
        url: format!("mem://c/{id}"),
        sha256: [7; 32],
    })
}

#[test]
fn a_stored_body_holds_no_bytes_and_publishes_its_claim() {
    let mut j = Join::new(limits());
    let m = j.mirror_started(head("a", "t_x"), at(0)).unwrap();
    j.mirror_body(m, stored("a"), at(0));
    assert_eq!(j.pending_bytes(), 0);
    j.outcome(outcome("a", 200), at(1));
    match j.drain().as_slice() {
        [Emit::Publish { body, .. }] => assert_eq!(*body, stored("a")),
        other => panic!("{other:?}"),
    }
}

#[test]
#[allow(clippy::many_single_char_names)]
fn a_stored_body_that_gets_no_record_is_discarded() {
    let mut j = Join::new(Limits {
        timeout: T,
        max_pending: 8,
        max_pending_bytes: 4,
    });
    // A failed write.
    let a = j.mirror_started(head("a", "t_x"), at(0)).unwrap();
    j.mirror_body(a, stored("a"), at(0));
    j.outcome(outcome("a", 500), at(1));
    assert_eq!(labels(&mut j), ["discard mem://c/a", "drop status"]);
    // A write whose body came after its mirror was aborted.
    let b = j.mirror_started(head("b", "t_y"), at(0)).unwrap();
    j.mirror_aborted(b, DropReason::MirrorIncomplete, at(0));
    assert_eq!(labels(&mut j), ["drop mirror_incomplete"]);
    j.mirror_body(b, stored("b"), at(0));
    assert_eq!(labels(&mut j), ["discard mem://c/b"]);
    // An inline body over the byte bound is dropped; a stored one is not
    // counted against it.
    let c = j.mirror_started(head("c", "t_z"), at(0)).unwrap();
    j.mirror_body(c, Bytes::from_static(b"12345"), at(0));
    assert_eq!(labels(&mut j), ["drop overflow"]);
    let d = j.mirror_started(head("d", "t_w"), at(0)).unwrap();
    j.mirror_body(d, stored("d"), at(0));
    j.mirror_aborted(d, DropReason::MirrorIncomplete, at(0));
    assert_eq!(
        labels(&mut j),
        ["discard mem://c/d", "drop mirror_incomplete"]
    );
}
