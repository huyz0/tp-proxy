use super::*;

#[test]
fn p09_judges_the_capture_budget_after_the_capture_tier_records_it() {
    let Some((_, checks)) = GATES.iter().find(|(p, _)| *p == "P09") else {
        panic!("P09 has a gate row")
    };
    let e2e = checks
        .iter()
        .position(|c| matches!(c, Check::E2e(t) if t.contains(&"capture")));
    let budget = checks.iter().position(
        |c| matches!(c, Check::CaptureWrite { p50_us } if *p50_us == CAPTURE_ADDED_P50_US),
    );
    assert!(e2e.is_some() && e2e < budget, "{checks:?}");
}

#[test]
fn p10_runs_the_replay_tier_and_holds_the_replayers_floor() {
    let Some((_, checks)) = GATES.iter().find(|(p, _)| *p == "P10") else {
        panic!("P10 has a gate row")
    };
    assert!(
        checks
            .iter()
            .any(|c| matches!(c, Check::E2e(t) if t == &["replay"]))
    );
    assert!(
        checks
            .iter()
            .any(|c| matches!(c, Check::Coverage(c) if c == &["tpx-replay"]))
    );
    assert!(checks.iter().any(|c| matches!(c, Check::Traced)));
}

#[test]
fn p12_judges_the_scale_records_after_both_scale_tiers_write_them() {
    let Some((_, checks)) = GATES.iter().find(|(p, _)| *p == "P12") else {
        panic!("P12 has a gate row")
    };
    let tiers = checks.iter().position(|c| {
        matches!(c, Check::E2e(t) if t.contains(&"scale") && t.contains(&"scale --backend extproc"))
    });
    for judge in [
        checks
            .iter()
            .position(|c| matches!(c, Check::Sweep { p99_us: 1_000, .. })),
        checks.iter().position(|c| matches!(c, Check::ColdStorm(1))),
        checks
            .iter()
            .position(|c| matches!(c, Check::Soak { seconds: 1_800, .. })),
    ] {
        assert!(
            tiers.is_some() && judge.is_some() && tiers < judge,
            "{checks:?}"
        );
    }
}
