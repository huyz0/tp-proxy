use std::time::Duration;

use bytes::Bytes;

use proptest::prelude::*;
use tpx_core::{LogicalNamespace, PhysicalNamespace, Region, Route, TenantId};

use super::*;

const T: Duration = Duration::from_secs(5);

fn limits() -> Limits {
    Limits {
        timeout: T,
        max_pending: 100,
        max_pending_bytes: 1 << 20,
    }
}

fn at(ms: u64) -> Timestamp {
    Timestamp::from_nanos(ms * 1_000_000)
}

fn head(id: &str, ns: &str) -> MirrorHead {
    MirrorHead {
        request_id: id.into(),
        tenant: TenantId::parse("acme").unwrap(),
        logical: LogicalNamespace::parse("orders").unwrap(),
        physical: PhysicalNamespace::parse(ns).unwrap(),
        region: Region::parse("b").unwrap(),
        route: Route::Write,
        method: "POST".into(),
        content_type: Some("application/json".into()),
    }
}

fn outcome(id: MirrorId, status: u16) -> Outcome {
    Outcome { id, status }
}

fn body(id: &str) -> Bytes {
    Bytes::from(format!("{{\"id\":\"{id}\"}}"))
}

/// Start a mirror and complete its body at `ms`.
fn mirror(j: &mut Join, id: &str, ns: &str, ms: u64) -> MirrorId {
    let m = j.mirror_started(head(id, ns), at(ms)).unwrap();
    j.mirror_body(m, body(id), at(ms));
    m
}

fn label(e: &Emit) -> String {
    match e {
        Emit::Publish { head, status, .. } => format!("publish {} {status}", head.request_id),
        Emit::DeadLetter { head, reason, .. } => {
            format!("dead {} {}", head.request_id, reason.as_str())
        }
        Emit::Dropped { reason, .. } => format!("drop {}", reason.as_str()),
        Emit::Gap { .. } => "gap".into(),
        Emit::Discard { claim } => format!("discard {}", claim.url),
    }
}

fn labels(j: &mut Join) -> Vec<String> {
    j.drain().iter().map(label).collect()
}

#[test]
fn a_2xx_publishes_the_body_whichever_arrives_first() {
    let mut j = Join::new(limits());
    let a = mirror(&mut j, "a", "t_x", 0);
    assert!(labels(&mut j).is_empty());
    j.outcome(outcome(a, 200), at(1));
    let e = j.drain();
    assert_eq!(
        e,
        [Emit::Publish {
            id: a,
            head: head("a", "t_x"),
            status: 200,
            body: body("a").into()
        }]
    );

    // Outcome before the body.
    let m = j.mirror_started(head("b", "t_x"), at(0)).unwrap();
    j.outcome(outcome(m, 201), at(2));
    assert!(labels(&mut j).is_empty());
    j.mirror_body(m, body("b"), at(3));
    assert_eq!(labels(&mut j), ["publish b 201"]);
    assert_eq!((j.pending(), j.pending_bytes()), (0, 0));
    // An outcome for a stream already decided changes nothing.
    j.outcome(outcome(m, 500), at(4));
    assert!(labels(&mut j).is_empty());
}

#[test]
fn a_rejected_write_is_dropped_and_counted() {
    let mut j = Join::new(limits());
    let a = mirror(&mut j, "a", "t_x", 0);
    j.outcome(outcome(a, 429), at(1));
    let b = mirror(&mut j, "b", "t_x", 1);
    j.outcome(outcome(b, 0), at(2));
    let c = mirror(&mut j, "c", "t_x", 2);
    j.outcome(outcome(c, 400), at(3));
    assert_eq!(
        labels(&mut j),
        ["drop status", "drop status", "drop status"]
    );
    assert_eq!(j.pending(), 0);
}

/// P09-AC8: a mirror whose outcome never arrives is dead-lettered with
/// reason `no_outcome` once the join timeout passes.
#[test]
fn p09_ac8_a_mirror_without_outcome_dead_letters_at_the_timeout() {
    let mut j = Join::new(limits());
    let a = mirror(&mut j, "a", "t_x", 1_000);
    j.tick(at(5_999));
    assert!(labels(&mut j).is_empty());
    j.tick(at(6_000));
    let e = j.drain();
    assert_eq!(
        e,
        [Emit::DeadLetter {
            id: a,
            head: head("a", "t_x"),
            reason: DeadLetterReason::NoOutcome,
            body: body("a").into()
        }]
    );
    // A late outcome for it changes nothing: its record is a dead letter.
    j.outcome(outcome(a, 200), at(6_001));
    j.tick(at(11_001));
    assert!(labels(&mut j).is_empty());
}

#[test]
fn a_body_still_streaming_is_not_timed_out() {
    let mut j = Join::new(limits());
    let m = j.mirror_started(head("a", "t_x"), at(0)).unwrap();
    j.tick(at(59_999));
    assert!(labels(&mut j).is_empty());
    j.mirror_body(m, body("a"), at(59_999));
    j.tick(at(64_999));
    assert_eq!(labels(&mut j), ["dead a no_outcome"]);
}

/// A mirror whose handler vanished without a word is given up once
/// `STALL_FACTOR` timeouts have passed, and a success it had is a gap.
#[test]
fn a_mirror_whose_body_never_comes_is_given_up() {
    let mut j = Join::new(limits());
    let a = j.mirror_started(head("a", "t_x"), at(0)).unwrap();
    j.outcome(outcome(a, 200), at(2));
    j.tick(at(59_999));
    assert!(labels(&mut j).is_empty());
    j.tick(at(60_000));
    assert_eq!(labels(&mut j), ["gap", "drop mirror_incomplete"]);
}

#[test]
fn a_drop_after_its_success_arrived_is_a_gap() {
    let mut j = Join::new(limits());
    let m = j.mirror_started(head("a", "t_x"), at(0)).unwrap();
    j.outcome(outcome(m, 201), at(1));
    j.mirror_aborted(m, DropReason::BodyTooLarge, at(2));
    assert_eq!(labels(&mut j), ["gap", "drop body_too_large"]);
}

/// P16-AC3: a write is decided as soon as its own body and outcome are
/// in, whatever earlier writes to its namespace are still doing: one that
/// is still streaming, or one that will never have an outcome.
#[test]
fn p16_ac3_a_write_never_waits_for_another_in_its_namespace() {
    let mut j = Join::new(limits());
    let slow = j.mirror_started(head("slow", "t_x"), at(0)).unwrap();
    let silent = mirror(&mut j, "silent", "t_x", 1);
    let quick = mirror(&mut j, "quick", "t_x", 2);
    j.outcome(outcome(quick, 200), at(3));
    assert_eq!(labels(&mut j), ["publish quick 200"]);
    j.tick(at(5_001));
    assert_eq!(labels(&mut j), ["dead silent no_outcome"]);
    j.mirror_body(slow, body("slow"), at(9_000));
    j.outcome(outcome(slow, 200), at(9_001));
    assert_eq!(labels(&mut j), ["publish slow 200"]);
    let _ = silent;
    assert_eq!(j.pending(), 0);
}

/// Writes that follow one another, each complete before the next starts,
/// leave in that order.
#[test]
fn writes_that_follow_one_another_keep_their_order() {
    let mut j = Join::new(limits());
    for (n, name) in ["a", "b", "c"].into_iter().enumerate() {
        let m = mirror(&mut j, name, "t_x", n as u64);
        j.outcome(outcome(m, 200), at(n as u64));
    }
    assert_eq!(
        labels(&mut j),
        ["publish a 200", "publish b 200", "publish c 200"]
    );
}

/// P16-AC2: an outcome belongs to the stream that carried it, so two
/// streams with one request id (a retry after an aborted first attempt,
/// or a client reusing an id) are each decided on their own.
#[test]
fn p16_ac2_streams_sharing_a_request_id_are_each_decided() {
    let mut j = Join::new(limits());
    let first = j.mirror_started(head("a", "t_x"), at(0)).unwrap();
    let retry = mirror(&mut j, "a", "t_y", 1);
    j.mirror_aborted(first, DropReason::MirrorIncomplete, at(2));
    j.outcome(outcome(retry, 200), at(3));
    assert_eq!(labels(&mut j), ["drop mirror_incomplete", "publish a 200"]);
    let x = mirror(&mut j, "b", "t_x", 4);
    let y = mirror(&mut j, "b", "t_z", 4);
    j.outcome(outcome(y, 500), at(5));
    j.outcome(outcome(x, 200), at(5));
    assert_eq!(labels(&mut j), ["drop status", "publish b 200"]);
    assert_eq!(j.pending(), 0);
}

#[test]
fn a_broken_mirror_is_dropped_and_its_success_is_a_gap() {
    let mut j = Join::new(limits());
    let m = j.mirror_started(head("a", "t_x"), at(0)).unwrap();
    j.outcome(outcome(m, 200), at(1));
    j.mirror_aborted(m, DropReason::MirrorIncomplete, at(1));
    assert_eq!(labels(&mut j), ["gap", "drop mirror_incomplete"]);
    // Events for a mirror already gone do nothing.
    j.mirror_aborted(m, DropReason::BodyTooLarge, at(3));
    j.mirror_body(m, body("a"), at(3));
    j.outcome(outcome(m, 200), at(3));
    assert!(labels(&mut j).is_empty());
}

#[test]
fn the_table_is_bounded_by_count_and_bytes() {
    let mut j = Join::new(Limits {
        timeout: T,
        max_pending: 2,
        max_pending_bytes: 20,
    });
    mirror(&mut j, "a", "t_x", 0);
    let b = j.mirror_started(head("b", "t_y"), at(0)).unwrap();
    assert_eq!(j.mirror_started(head("c", "t_z"), at(0)), None);
    assert_eq!(labels(&mut j), ["drop overflow"]);
    j.mirror_body(b, Bytes::from(vec![b'x'; 11]), at(0));
    assert_eq!(labels(&mut j), ["drop overflow"]);
    assert_eq!(j.pending_bytes(), body("a").len());
}

#[test]
fn drop_reasons_have_labels() {
    let all = [
        DropReason::Status,
        DropReason::MirrorIncomplete,
        DropReason::Overflow,
    ];
    let l: Vec<_> = all.iter().map(|r| r.as_str()).collect();
    assert_eq!(l, ["status", "mirror_incomplete", "overflow"]);
    let id = MirrorId::for_test(0);
    assert!(outcome(id, 204).succeeded() && !outcome(id, 300).succeeded());
}

#[derive(Debug, Clone)]
enum Ev {
    Start(usize),
    Body(usize),
    Outcome(usize),
    Tick(u64),
}

proptest! {
    /// Whatever the interleaving, each mirror is decided exactly once, at
    /// the latest when its body and outcome are both in (it never waits
    /// for another), and a write complete before another starts leaves
    /// before it.
    #[test]
    fn each_mirror_leaves_once_and_as_soon_as_it_is_complete(
        ns_of in proptest::collection::vec(0usize..3, 1..12),
        status_of in proptest::collection::vec(prop::sample::select(vec![200u16, 200, 429]), 12),
        order in proptest::collection::vec((0usize..3, 0usize..12, 0u64..3_000), 0..80),
    ) {
        let n = ns_of.len();
        let mut j = Join::new(limits());
        let mut ids: Vec<Option<MirrorId>> = vec![None; n];
        let mut started = vec![false; n];
        let mut has_body = vec![false; n];
        let mut told = vec![false; n];
        let mut start_step = vec![usize::MAX; n];
        let mut done_step = vec![usize::MAX; n];
        let mut now = 0u64;
        let mut evs: Vec<Ev> = order.into_iter().map(|(k, i, dt)| match k {
            0 => Ev::Start(i % n),
            1 => Ev::Body(i % n),
            _ => if dt > 2_500 { Ev::Tick(dt) } else { Ev::Outcome(i % n) },
        }).collect();
        // Finish everything, then let every timeout pass.
        for i in 0..n { evs.extend([Ev::Start(i), Ev::Body(i), Ev::Outcome(i)]); }
        evs.push(Ev::Tick(60_000));
        let name = |i: usize| format!("r{i}");
        let mut left: Vec<usize> = Vec::new();
        let mut decided = 0;
        for (step, ev) in evs.into_iter().enumerate() {
            match ev {
                Ev::Start(i) if !started[i] => {
                    started[i] = true;
                    start_step[i] = step;
                    ids[i] = j.mirror_started(head(&name(i), &format!("t_{}", ns_of[i])), at(0));
                }
                Ev::Body(i) if started[i] && !has_body[i] => {
                    has_body[i] = true;
                    if let Some(m) = ids[i] { j.mirror_body(m, body(&name(i)), at(now)); }
                }
                Ev::Outcome(i) if started[i] && !told[i] => {
                    told[i] = true;
                    if let Some(m) = ids[i] { j.outcome(outcome(m, status_of[i]), at(now)); }
                }
                Ev::Tick(dt) => { now += dt; j.tick(at(now)); }
                _ => {}
            }
            for e in j.drain() {
                match &e {
                    Emit::Publish { head, .. } | Emit::DeadLetter { head, .. } => {
                        left.push(head.request_id[1..].parse().unwrap());
                    }
                    Emit::Dropped { .. } => {}
                    Emit::Gap { .. } | Emit::Discard { .. } => continue,
                }
                decided += 1;
            }
            let complete = (0..n).filter(|&i| has_body[i] && told[i]).count();
            for i in 0..n {
                if has_body[i] && told[i] && done_step[i] == usize::MAX { done_step[i] = step; }
            }
            let started_n = started.iter().filter(|s| **s).count();
            prop_assert!(j.pending() <= started_n - complete, "a complete write is still pending");
        }
        prop_assert_eq!(decided, n);
        prop_assert_eq!(j.pending(), 0);
        let pos = |i: usize| left.iter().position(|x| *x == i);
        for (a, done) in done_step.iter().enumerate() {
            for (b, start) in start_step.iter().enumerate() {
                if let (Some(pa), Some(pb)) = (pos(a), pos(b)) && done < start {
                    prop_assert!(pa < pb, "{a} was complete before {b} started");
                }
            }
        }
    }
}

#[path = "stored_tests.rs"]
mod stored;
