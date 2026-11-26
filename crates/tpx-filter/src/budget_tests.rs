use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use proptest::prelude::*;

use super::*;

struct Count(Arc<AtomicUsize>);

impl Resume for Count {
    fn resume(self: Box<Self>) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

fn count() -> (Arc<AtomicUsize>, Box<dyn Resume>) {
    let n = Arc::new(AtomicUsize::new(0));
    (Arc::clone(&n), Box::new(Count(n)))
}

#[test]
fn requests_that_fit_go_at_once_and_the_rest_wait_in_order() {
    let mut b = Budget::default();
    let a = b.admit(10, 6, count().1);
    assert!(matches!(a, Admit::Now(_)));
    // 6 + 5 does not fit; 3 would, but it arrived behind a waiter.
    let (woke_b, r) = count();
    let Admit::Queued(qb) = b.admit(10, 5, r) else {
        panic!("fits")
    };
    let Admit::Queued(qc) = b.admit(10, 3, count().1) else {
        panic!("jumped the queue")
    };
    let Admit::Now(pa) = a else { unreachable!() };
    assert_eq!(b.used(), 6);
    let woken = b.release(10, pa);
    // Both now fit: 5 + 3.
    assert_eq!(woken.len(), 2);
    assert!(b.is_admitted(qb) && b.is_admitted(qc));
    for r in woken {
        r.resume();
    }
    assert_eq!(woke_b.load(Ordering::SeqCst), 1);
    assert_eq!(b.used(), 8);
}

#[test]
fn a_request_over_the_budget_goes_alone() {
    let mut b = Budget::default();
    let Admit::Now(big) = b.admit(10, 50, count().1) else {
        panic!("alone, it goes")
    };
    let Admit::Queued(small) = b.admit(10, 1, count().1) else {
        panic!("not beside it")
    };
    assert_eq!(b.release(10, big).len(), 1);
    assert!(b.is_admitted(small));
    assert_eq!(b.used(), 1);
}

#[test]
fn a_waiter_that_leaves_lets_the_next_in() {
    let mut b = Budget::default();
    let Admit::Now(a) = b.admit(10, 8, count().1) else {
        panic!()
    };
    let Admit::Queued(big) = b.admit(10, 9, count().1) else {
        panic!()
    };
    let Admit::Queued(small) = b.admit(10, 2, count().1) else {
        panic!()
    };
    // The big one gives up; the small one now fits beside `a`.
    assert_eq!(b.release(10, big).len(), 1);
    assert!(b.is_admitted(small) && !b.is_admitted(big));
    assert_eq!(b.in_flight(), 2);
    let _ = b.release(10, a);
    let _ = b.release(10, small);
    assert_eq!((b.used(), b.in_flight()), (0, 0));
}

#[test]
fn the_worker_budget_wakes_on_release() {
    let Admit::Now(a) = with(|b| b.admit(4, 4, count().1)) else {
        panic!()
    };
    let (woke, r) = count();
    let Admit::Queued(q) = with(|b| b.admit(4, 4, r)) else {
        panic!()
    };
    Home::Worker.release(4, a);
    assert_eq!(woke.load(Ordering::SeqCst), 1);
    assert!(with(|b| b.is_admitted(q)));
    Home::Worker.release(4, q);
}

#[derive(Debug, Clone)]
enum Op {
    Arrive(u64),
    Release(usize),
}

fn ops() -> impl Strategy<Value = Vec<Op>> {
    proptest::collection::vec(
        prop_oneof![
            (0u64..40).prop_map(Op::Arrive),
            (0usize..16).prop_map(Op::Release),
        ],
        1..80,
    )
}

proptest! {
    /// P13's budget property: charged bytes never pass the budget but for
    /// one oversized request alone; waiters are admitted in arrival order;
    /// once everything admitted is released, every waiter has been let in.
    #[test]
    fn the_budget_holds_and_admits_in_order(ops in ops()) {
        const LIMIT: u64 = 32;
        let mut b = Budget::default();
        let mut admitted: Vec<Place> = Vec::new();
        let mut waiting: Vec<Place> = Vec::new();
        let mut order: Vec<Place> = Vec::new();
        let mut arrivals: Vec<Place> = Vec::new();
        let take = |b: &Budget, waiting: &mut Vec<Place>, admitted: &mut Vec<Place>, order: &mut Vec<Place>| {
            let (now, still): (Vec<_>, Vec<_>) = waiting.iter().partition(|p| b.is_admitted(**p));
            *waiting = still;
            admitted.extend(&now);
            order.extend(now);
        };
        for op in ops {
            match op {
                Op::Arrive(charge) => match b.admit(LIMIT, charge, count().1) {
                    Admit::Now(p) => { admitted.push(p); order.push(p); arrivals.push(p); }
                    Admit::Queued(p) => { waiting.push(p); arrivals.push(p); }
                },
                Op::Release(i) if !admitted.is_empty() => {
                    let p = admitted.remove(i % admitted.len());
                    let _ = b.release(LIMIT, p);
                    take(&b, &mut waiting, &mut admitted, &mut order);
                }
                Op::Release(_) => {}
            }
            prop_assert!(b.used() <= LIMIT || b.in_flight() == 1, "used {} with {} in flight", b.used(), b.in_flight());
        }
        while let Some(p) = admitted.pop() {
            let _ = b.release(LIMIT, p);
            take(&b, &mut waiting, &mut admitted, &mut order);
        }
        prop_assert!(waiting.is_empty());
        prop_assert_eq!(order, arrivals);
        prop_assert_eq!(b.used(), 0);
    }
}

/// P17-AC5: a shared budget is one for the process, so a stream charged
/// on one thread and released on another frees its charge and wakes the
/// waiter, as an ext_proc task that moved between threads must.
#[test]
fn p17_ac5_a_shared_budget_is_released_from_any_thread() {
    let home = Home::Shared(Arc::default());
    let Admit::Now(a) = home.with(|b| b.admit(4, 4, count().1)) else {
        panic!("empty budget")
    };
    let (woke, r) = count();
    let Admit::Queued(q) = home.with(|b| b.admit(4, 4, r)) else {
        panic!("full budget")
    };
    let other = home.clone();
    std::thread::spawn(move || other.release(4, a))
        .join()
        .unwrap();
    assert_eq!(woke.load(Ordering::SeqCst), 1);
    assert!(home.with(|b| b.is_admitted(q)));
    assert_eq!(home.with(|b| b.used()), 4);
    assert_eq!(
        Home::Worker.with(|b| b.used()),
        0,
        "no worker budget touched"
    );
}
