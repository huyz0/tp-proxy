use super::*;
use crate::proc::testutil::write;

#[test]
fn three_leg_judges_the_module_against_envoy_alone() {
    let d = tempfile::tempdir().unwrap();
    let err = three_leg(d.path(), 300, 1_000).unwrap_err();
    assert!(err.contains("missing"), "{err}");
    let leg = |e50: u64, e99: u64, m50: u64, m99: u64| {
        json!({"envoy": {"p50_us": e50, "p99_us": e99},
               "module": {"p50_us": m50, "p99_us": m99}})
        .to_string()
    };
    write(d.path(), THREE_LEG, &leg(900, 1_700, 1_000, 1_600));
    assert!(three_leg(d.path(), 300, 1_000).is_ok());
    write(d.path(), THREE_LEG, &leg(900, 1_700, 1_300, 1_800));
    let err = three_leg(d.path(), 300, 1_000).unwrap_err();
    assert!(err.contains("p50 400 us"), "{err}");
    write(d.path(), THREE_LEG, &leg(900, 1_000, 1_000, 2_100));
    assert!(three_leg(d.path(), 300, 1_000).is_err());
    write(d.path(), THREE_LEG, "{}");
    assert!(
        three_leg(d.path(), 300, 1_000)
            .unwrap_err()
            .contains("no module.p50_us")
    );
    write(d.path(), THREE_LEG, "nope");
    assert!(
        three_leg(d.path(), 300, 1_000)
            .unwrap_err()
            .contains("not JSON")
    );
}

#[test]
fn p19_ac3_cache_miss_judges_the_miss_leg_against_envoy_alone() {
    let d = tempfile::tempdir().unwrap();
    assert!(cache_miss(d.path(), 500).unwrap_err().contains("missing"));
    let rec = |envoy: u64, miss: u64| {
        json!({"envoy": {"p50_us": envoy}, "miss": {"p50_us": miss}}).to_string()
    };
    write(d.path(), THREE_LEG, &rec(900, 1_300));
    assert!(cache_miss(d.path(), 500).is_ok());
    write(d.path(), THREE_LEG, &rec(900, 1_500));
    let err = cache_miss(d.path(), 500).unwrap_err();
    assert!(err.contains("p50 600 us"), "{err}");
    write(d.path(), THREE_LEG, &rec(900, 800));
    assert!(
        cache_miss(d.path(), 0).is_ok(),
        "a negative difference is zero"
    );
    write(
        d.path(),
        THREE_LEG,
        &json!({"envoy": {"p50_us": 1}}).to_string(),
    );
    assert!(
        cache_miss(d.path(), 500)
            .unwrap_err()
            .contains("no miss.p50_us")
    );
}

#[test]
fn the_cmek_write_budget_judges_the_difference_of_p50s() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    assert!(cmek_write(d, 500).unwrap_err().contains("missing"));
    let rec = |added: i64| json!({"paired_added_p50_us": added}).to_string();
    write(d, CMEK_WRITE, &rec(300));
    cmek_write(d, 500).unwrap();
    write(d, CMEK_WRITE, &rec(-40));
    cmek_write(d, 0).unwrap();
    write(d, CMEK_WRITE, &rec(600));
    let err = cmek_write(d, 500).unwrap_err();
    assert!(err.contains("p50 600 us"), "{err}");
    write(d, CMEK_WRITE, r#"{"plain": {}}"#);
    assert!(
        cmek_write(d, 500)
            .unwrap_err()
            .contains("no paired_added_p50_us")
    );
}

#[test]
fn the_capture_budget_reads_its_own_record() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    assert!(
        capture_write(d, 200)
            .unwrap_err()
            .contains("capture.json is missing")
    );
    write(d, CAPTURE, &json!({"paired_added_p50_us": 150}).to_string());
    capture_write(d, 200).unwrap();
    let err = capture_write(d, 100).unwrap_err();
    assert_eq!(
        err,
        "capture: capture adds p50 150 us to a write; budget 100"
    );
}

#[test]
fn parses_cachegrind_summaries() {
    let out =
        "==17660== Cachegrind, a cache profiler\n==17660== \n==17660== I refs:        1,316,333\n";
    assert_eq!(parse_irefs(out), Some(1_316_333));
    assert_eq!(parse_irefs("==1== I   refs: 9\n"), None);
    assert_eq!(parse_irefs("nothing here"), None);
}

#[test]
fn finds_the_bench_executable() {
    let json = concat!(
        r#"{"reason":"compiler-artifact","target":{"name":"tpx_core"},"executable":null}"#,
        "\n",
        "not json\n",
        r#"{"reason":"compiler-artifact","target":{"name":"instructions"},"executable":"/t/instructions-1"}"#,
        "\n",
        r#"{"reason":"build-finished","success":true}"#,
    );
    assert_eq!(
        executable(json, "instructions").as_deref(),
        Some("/t/instructions-1")
    );
    assert_eq!(executable(json, "other"), None);
}

#[test]
fn per_call_divides_out_start_up() {
    assert_eq!(per_call(439_218, 1_316_333, 1_000), Ok(878));
    assert!(per_call(10, 10, 1_000).is_err());
    assert!(per_call(10, 20, 0).is_err());
}

#[test]
fn the_gate_needs_every_case_recorded() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    assert!(recorded(d, &["a"]).unwrap_err().contains("missing"));
    write(d, RECORD, "{");
    assert!(recorded(d, &["a"]).unwrap_err().contains("not JSON"));
    let counts = BTreeMap::from([("a".to_owned(), 5), ("z".to_owned(), 0)]);
    write(
        d,
        RECORD,
        &record(&counts, "valgrind-3.22.0", "rustc 1.97.0"),
    );
    recorded(d, &["a"]).unwrap();
    let err = recorded(d, &["a", "b", "z"]).unwrap_err();
    assert!(err.contains("no count for: b, z"), "{err}");
}

#[test]
fn budgets_fail_when_over_unset_or_unrecorded() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    assert!(within(d, &[("a", Some(1))]).is_err());
    let counts = BTreeMap::from([("a".to_owned(), 5)]);
    write(d, RECORD, &record(&counts, "v", "r"));
    within(d, &[("a", Some(5))]).unwrap();
    let err = within(d, &[("a", Some(4)), ("b", Some(9)), ("c", None)]).unwrap_err();
    assert!(err.contains("a: 5 instructions, budget 4"), "{err}");
    assert!(err.contains("b: not recorded"), "{err}");
    assert!(err.contains("c: no budget set"), "{err}");
}
