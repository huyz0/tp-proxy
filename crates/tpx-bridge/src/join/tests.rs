use std::time::Duration;

use bytes::Bytes;

use proptest::prelude::*;
use tpx_core::{LogicalNamespace, Region, TenantId};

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

fn outcome(id: &str, status: u16) -> Outcome {
    Outcome {
        request_id: id.into(),
        status,
        route: Some(Route::Write),
    }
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
    mirror(&mut j, "a", "t_x", 0);
    assert!(labels(&mut j).is_empty());
    j.outcome(outcome("a", 200), at(1));
    let e = j.drain();
    assert_eq!(
        e,
        [Emit::Publish {
            head: head("a", "t_x"),
            status: 200,
            body: body("a").into()
        }]
    );

    // Outcome before the body.
    let m = j.mirror_started(head("b", "t_x"), at(0)).unwrap();
    j.outcome(outcome("b", 201), at(2));
    assert!(labels(&mut j).is_empty());
    j.mirror_body(m, body("b"), at(3));
    assert_eq!(labels(&mut j), ["publish b 201"]);

    // Outcome before the mirror itself: it waits as an orphan.
    j.outcome(outcome("c", 200), at(4));
    mirror(&mut j, "c", "t_x", 5);
    assert_eq!(labels(&mut j), ["publish c 200"]);
    assert_eq!((j.pending(), j.pending_bytes()), (0, 0));
}

#[test]
fn a_rejected_write_is_dropped_and_counted() {
    let mut j = Join::new(limits());
    mirror(&mut j, "a", "t_x", 0);
    j.outcome(outcome("a", 429), at(1));
    mirror(&mut j, "b", "t_x", 1);
    j.outcome(outcome("b", 0), at(2));
    mirror(&mut j, "c", "t_x", 2);
    j.outcome(outcome("c", 400), at(3));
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
    mirror(&mut j, "a", "t_x", 1_000);
    j.tick(at(5_999));
    assert!(labels(&mut j).is_empty());
    j.tick(at(6_000));
    let e = j.drain();
    assert_eq!(
        e,
        [Emit::DeadLetter {
            head: head("a", "t_x"),
            reason: DeadLetterReason::NoOutcome,
            body: body("a").into()
        }]
    );
    // A late outcome for it is an orphan: 2xx and no mirror is a gap.
    j.outcome(outcome("a", 200), at(6_001));
    j.tick(at(11_001));
    assert_eq!(labels(&mut j), ["gap"]);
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

/// A mirror whose handler vanished without a word holds its namespace
/// only until `STALL_FACTOR` timeouts have passed, and a success it had
/// is a gap.
#[test]
fn a_mirror_whose_body_never_comes_is_given_up() {
    let mut j = Join::new(limits());
    j.mirror_started(head("a", "t_x"), at(0)).unwrap();
    mirror(&mut j, "b", "t_x", 1);
    j.outcome(outcome("a", 200), at(2));
    j.outcome(outcome("b", 200), at(2));
    j.tick(at(59_999));
    assert!(labels(&mut j).is_empty(), "b waits behind a");
    j.tick(at(60_000));
    assert_eq!(
        labels(&mut j),
        ["gap", "drop mirror_incomplete", "publish b 200"]
    );
}

#[test]
fn a_drop_after_its_success_arrived_is_a_gap() {
    let mut j = Join::new(limits());
    let m = j.mirror_started(head("a", "t_x"), at(0)).unwrap();
    j.outcome(outcome("a", 201), at(1));
    j.mirror_aborted(m, DropReason::BodyTooLarge, at(2));
    assert_eq!(labels(&mut j), ["gap", "drop body_too_large"]);
}

#[test]
fn records_leave_in_mirror_order_per_namespace() {
    let mut j = Join::new(limits());
    mirror(&mut j, "a", "t_x", 0);
    mirror(&mut j, "b", "t_x", 0);
    mirror(&mut j, "z", "t_y", 0);
    j.outcome(outcome("b", 200), at(1));
    j.outcome(outcome("z", 200), at(1));
    // b waits behind a; t_y is not held up by t_x.
    assert_eq!(labels(&mut j), ["publish z 200"]);
    j.outcome(outcome("a", 200), at(2));
    assert_eq!(labels(&mut j), ["publish a 200", "publish b 200"]);
}

#[test]
fn a_timed_out_head_releases_the_writes_behind_it() {
    let mut j = Join::new(limits());
    mirror(&mut j, "a", "t_x", 0);
    mirror(&mut j, "b", "t_x", 10);
    j.outcome(outcome("b", 200), at(11));
    j.tick(at(5_000));
    assert_eq!(labels(&mut j), ["dead a no_outcome", "publish b 200"]);
}

#[test]
fn duplicate_request_ids_dead_letter_both() {
    let mut j = Join::new(limits());
    mirror(&mut j, "a", "t_x", 0);
    mirror(&mut j, "a", "t_x", 1);
    j.outcome(outcome("a", 200), at(2));
    assert_eq!(
        labels(&mut j),
        ["dead a duplicate_request_id", "dead a duplicate_request_id"]
    );
    assert_eq!(j.pending(), 0);
    // Once neither is pending, the id is free again.
    mirror(&mut j, "a", "t_x", 3);
    j.outcome(outcome("a", 200), at(4));
    assert_eq!(labels(&mut j), ["publish a 200"]);
}

#[test]
fn a_broken_mirror_is_dropped_and_its_success_is_a_gap() {
    let mut j = Join::new(limits());
    let m = j.mirror_started(head("a", "t_x"), at(0)).unwrap();
    j.mirror_aborted(m, DropReason::MirrorIncomplete, at(1));
    assert_eq!(labels(&mut j), ["drop mirror_incomplete"]);
    j.outcome(outcome("a", 200), at(2));
    j.tick(at(5_001));
    assert!(labels(&mut j).is_empty());
    j.tick(at(5_002));
    assert_eq!(labels(&mut j), ["gap"]);
    // Events for a mirror already gone do nothing.
    j.mirror_aborted(m, DropReason::BodyTooLarge, at(3));
    j.mirror_body(m, body("a"), at(3));
    assert!(labels(&mut j).is_empty());
}

#[test]
fn a_failed_orphan_expires_quietly() {
    let mut j = Join::new(limits());
    j.outcome(outcome("a", 503), at(0));
    j.tick(at(5_000));
    assert!(labels(&mut j).is_empty());
    // Its stale order entry is skipped once the orphan has joined a mirror.
    j.outcome(outcome("b", 200), at(5_000));
    mirror(&mut j, "b", "t_x", 5_001);
    j.tick(at(20_000));
    assert_eq!(labels(&mut j), ["publish b 200"]);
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

    // Orphans: the oldest goes first, as a gap when it was a success.
    j.outcome(outcome("o1", 200), at(0));
    j.outcome(outcome("o2", 500), at(0));
    j.outcome(outcome("o3", 500), at(0));
    assert_eq!(labels(&mut j), ["gap"]);
    j.outcome(outcome("o4", 500), at(0));
    assert!(labels(&mut j).is_empty());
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
    assert!(outcome("a", 204).succeeded() && !outcome("a", 300).succeeded());
}

#[derive(Debug, Clone)]
enum Ev {
    Start(usize),
    Body(usize),
    Outcome(usize),
    Tick(u64),
}

proptest! {
    /// Whatever the interleaving, each mirror is decided exactly once, and
    /// per namespace in the order the mirrors started.
    #[test]
    fn each_mirror_leaves_once_and_in_order(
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
        let mut start_order: Vec<Vec<usize>> = vec![Vec::new(); 3];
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
        for ev in evs {
            match ev {
                Ev::Start(i) if !started[i] => {
                    started[i] = true;
                    ids[i] = j.mirror_started(head(&name(i), &format!("t_{}", ns_of[i])), at(0));
                    start_order[ns_of[i]].push(i);
                }
                Ev::Body(i) if started[i] && !has_body[i] => {
                    has_body[i] = true;
                    if let Some(m) = ids[i] { j.mirror_body(m, body(&name(i)), at(now)); }
                }
                Ev::Outcome(i) if !told[i] => {
                    told[i] = true;
                    j.outcome(outcome(&name(i), status_of[i]), at(now));
                }
                Ev::Tick(dt) => { now += dt; j.tick(at(now)); }
                _ => {}
            }
        }
        let mut left: Vec<Vec<usize>> = vec![Vec::new(); 3];
        let mut decided = 0;
        for e in j.drain() {
            let id = match &e {
                Emit::Publish { head, .. } | Emit::DeadLetter { head, .. } => head.request_id.clone(),
                Emit::Dropped { .. } => { decided += 1; continue; }
                Emit::Gap { .. } | Emit::Discard { .. } => continue,
            };
            decided += 1;
            let i: usize = id[1..].parse().unwrap();
            left[ns_of[i]].push(i);
        }
        prop_assert_eq!(decided, n);
        for ns in 0..3 {
            let pos = |i: &usize| start_order[ns].iter().position(|x| x == i).unwrap();
            let p: Vec<usize> = left[ns].iter().map(pos).collect();
            prop_assert!(p.windows(2).all(|w| w[0] < w[1]), "{:?} vs {:?}", left[ns], start_order[ns]);
        }
        prop_assert_eq!(j.pending(), 0);
    }
}

#[path = "stored_tests.rs"]
mod stored;
