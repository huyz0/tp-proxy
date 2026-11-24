use super::*;

#[test]
fn p09_judges_the_capture_budget_after_the_capture_tier_records_it() {
    let Some((_, checks)) = GATES.iter().find(|(p, _)| *p == "P09") else {
        panic!("P09 has a gate row")
    };
    let e2e = checks
        .iter()
        .position(|c| matches!(c, Check::E2e(t) if t.contains(&"capture")));
    let budget = checks
        .iter()
        .position(|c| matches!(c, Check::CaptureWrite { p50_us: 200 }));
    assert!(e2e.is_some() && e2e < budget, "{checks:?}");
}
