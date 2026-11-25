//! `Check::Previous`: the P12 gate expands every earlier gate in place.

use super::*;

#[test]
fn p12_runs_every_earlier_gate_each_distinct_check_once() {
    use std::cell::RefCell;
    let (_, checks) = GATES.iter().find(|(p, _)| *p == "P12").unwrap();
    let seq = sequence("P12", checks);
    // Every earlier gate's rows, in table order, between P12's Ci and the
    // rest of P12's own.
    let mut phases: Vec<&str> = seq.iter().map(|(p, _)| *p).collect();
    phases.dedup();
    let earlier: Vec<&str> = GATES
        .iter()
        .map(|(p, _)| *p)
        .take_while(|p| *p != "P12")
        .collect();
    assert_eq!(phases.first(), Some(&"P12"));
    assert_eq!(&phases[1..phases.len() - 1], earlier.as_slice());
    assert_eq!(phases.last(), Some(&"P12"));
    assert!(!seq.iter().any(|(_, c)| matches!(c, Check::Previous)));

    // Through the runners: ci once, each tier and crate once, except a
    // perf tier, which runs again for the row whose judge reads it.
    let calls = RefCell::new(Vec::new());
    let ci = |_: &Path| -> Outcome {
        calls.borrow_mut().push("ci".to_owned());
        Ok(())
    };
    let cov = |_: &Path, c: &str| -> Outcome {
        calls.borrow_mut().push(format!("cov {c}"));
        Ok(())
    };
    let e2e = |_: &Path, t: &str| -> Outcome {
        calls.borrow_mut().push(format!("e2e {t}"));
        Ok(())
    };
    let fns = Runners {
        ci: &ci,
        cov: &cov,
        e2e: &e2e,
    };
    let mut done = BTreeSet::new();
    for (p, c) in &seq {
        if matches!(
            c,
            Check::Ci | Check::Coverage(_) | Check::E2e(_) | Check::Prove
        ) {
            one(Path::new("."), p, c, &fns, &mut done).unwrap();
        }
    }
    let calls = calls.into_inner();
    let count = |k: &str| calls.iter().filter(|c| *c == k).count();
    assert_eq!(count("ci"), 1);
    assert_eq!(count("e2e read"), 1);
    assert_eq!(count("e2e --prove"), 1);
    assert_eq!(count("e2e scale --backend extproc"), 1);
    assert_eq!(count("e2e perf"), 2, "P07's and P11's: {calls:?}");
    for c in &calls {
        if !c.starts_with("e2e perf") {
            assert_eq!(count(c), 1, "{c} ran twice");
        }
    }
    // A judge comes after the tier that writes its record.
    let at = |want: fn(&Check) -> bool| seq.iter().position(|(_, c)| want(c)).unwrap();
    let three_leg = at(|c| matches!(c, Check::ThreeLeg { .. }));
    let perf = at(|c| matches!(c, Check::E2e(t) if t.contains(&"perf")));
    assert!(perf < three_leg);
}

#[test]
fn repeated_checks_after_the_first_are_skipped_and_cheap_ones_run_for_real() {
    let root = crate::proc::workspace_root();
    let fail = |_: &Path| -> Outcome { Err("not called".into()) };
    let fail2 = |_: &Path, _: &str| -> Outcome { Err("not called".into()) };
    let fns = Runners {
        ci: &fail,
        cov: &fail2,
        e2e: &fail2,
    };
    let mut done = BTreeSet::new();
    let skills = Check::Skills(&[]);
    let proto = Check::FrozenProto("proto/tpx/resolver/v1/resolver.proto");
    for c in [&Check::Traced, &Check::Adrs(29), &skills, &proto] {
        one(&root, "P12", c, &fns, &mut done).unwrap();
    }
    // Each again is a no-op, so a check that would fail cannot run twice.
    let ci = Check::Ci;
    done.insert(format!("{ci:?}"));
    for c in [&Check::Traced, &Check::Adrs(29), &skills, &proto, &ci] {
        one(&root, "P12", c, &fns, &mut done).unwrap();
    }
    // Traced is per phase: another phase's runs.
    assert!(one(&root, "P99", &Check::Traced, &fns, &mut done).is_err());
}
