use serde_json::{Value, json};

use super::*;
use crate::proc::testutil::write;

fn attempt(envoy_p99: u64, p50: u64, p99: u64) -> Value {
    json!({"envoy": {"p50_us": 100, "p99_us": envoy_p99, "n": 5000}, "module": {"p50_us": p50, "p99_us": p99, "n": 5000}})
}

fn level(c: u64, envoy_p99: u64, p50: u64, p99: u64) -> Value {
    let a = attempt(envoy_p99, p50, p99);
    json!({"c": c, "attempts": [a, a, a]})
}

fn sweep_doc(levels: &[Value]) -> String {
    json!({"leg": "module", "levels": levels}).to_string()
}

#[test]
fn p12_ac1_the_sweep_is_judged_at_every_level() {
    let dir = tempfile::tempdir().unwrap();
    let ok: Vec<Value> = LEVELS.iter().map(|c| level(*c, 900, 500, 1500)).collect();
    write(dir.path(), SWEEP, &sweep_doc(&ok));
    assert!(sweep(dir.path(), 1000, 5.0).is_ok());

    // One level adding a full millisecond fails, naming it.
    let mut slow = ok.clone();
    slow[3] = level(128, 900, 500, 1900);
    write(dir.path(), SWEEP, &sweep_doc(&slow));
    let err = sweep(dir.path(), 1000, 5.0).unwrap_err();
    assert!(err.contains("c=128: no attempt"), "{err}");
    assert!(err.contains("1000 us/3.80"), "{err}");

    // One clean attempt among noisy ones passes the level.
    let mut retried = ok.clone();
    let noisy = attempt(900, 500, 1900);
    retried[3] = json!({"c": 128, "attempts": [noisy, noisy, attempt(900, 500, 1500)]});
    write(dir.path(), SWEEP, &sweep_doc(&retried));
    assert!(sweep(dir.path(), 1000, 5.0).is_ok());
    // Best of three means three were measured, each on enough requests.
    retried[3] = json!({"c": 128, "attempts": [attempt(900, 500, 1500)]});
    write(dir.path(), SWEEP, &sweep_doc(&retried));
    let err = sweep(dir.path(), 1000, 5.0).unwrap_err();
    assert!(err.contains("c=128: 1 attempt(s), not 3"), "{err}");
    let mut thin = attempt(900, 500, 1500);
    thin["module"]["n"] = json!(12);
    retried[3] = json!({"c": 128, "attempts": [thin, thin, thin]});
    write(dir.path(), SWEEP, &sweep_doc(&retried));
    let err = sweep(dir.path(), 1000, 5.0).unwrap_err();
    assert!(err.contains("module measured 12 requests"), "{err}");
    retried[3] = json!({"c": 128, "attempts": []});
    write(dir.path(), SWEEP, &sweep_doc(&retried));
    assert!(
        sweep(dir.path(), 1000, 5.0)
            .unwrap_err()
            .contains("no attempts")
    );

    // Tail amplification of 5 fails.
    let mut tail = ok.clone();
    tail[0] = level(1, 2000, 300, 1500);
    write(dir.path(), SWEEP, &sweep_doc(&tail));
    let err = sweep(dir.path(), 1000, 5.0).unwrap_err();
    assert!(
        err.contains("c=1: no attempt") && err.contains("/5.00"),
        "{err}"
    );

    // A missing level is not a pass.
    write(dir.path(), SWEEP, &sweep_doc(&ok[..3]));
    let err = sweep(dir.path(), 1000, 5.0).unwrap_err();
    assert!(err.contains("no level c=128"), "{err}");

    // The ext_proc record is read when present, never judged.
    write(dir.path(), SWEEP, &sweep_doc(&ok));
    let x: Vec<Value> = LEVELS
        .iter()
        .map(|c| json!({"c": c, "attempts": [{"envoy": {"p99_us": 1}, "extproc": {"p50_us": 1, "p99_us": 99_999}}]}))
        .collect();
    write(
        dir.path(),
        SWEEP_EXTPROC,
        &json!({"leg": "extproc", "levels": x}).to_string(),
    );
    assert!(sweep(dir.path(), 1000, 5.0).is_ok());
}

#[test]
fn a_missing_record_names_the_tier_to_run() {
    let dir = tempfile::tempdir().unwrap();
    let err = sweep(dir.path(), 1000, 5.0).unwrap_err();
    assert!(err.contains("cargo xtask e2e scale"), "{err}");
    write(dir.path(), SWEEP, "not json");
    assert!(
        sweep(dir.path(), 1000, 5.0)
            .unwrap_err()
            .contains("not JSON")
    );
    write(dir.path(), SWEEP, "{}");
    assert!(sweep(dir.path(), 1000, 5.0).unwrap_err().contains("no leg"));
}

fn soak_doc(seconds: u64, capture: bool) -> Value {
    json!({
        "seconds": seconds,
        "requests": 360_000,
        "errors": 0,
        "new_tenants": {"probes": 1800, "outage_503": 120, "other_503": 0, "unexpected": 0},
        "memory": {"envoy": {"growth_pct": 1.5}},
        "capture": if capture {
            json!({"writes_ok": 10, "published": 10, "gap_total": 0, "gap_alert": 0, "dropped": 0, "dead_letters": 0})
        } else {
            Value::Null
        },
    })
}

fn write_soaks(dir: &Path, module: &Value, extproc: &Value) {
    write(dir, SOAKS[0], &module.to_string());
    write(dir, SOAKS[1], &extproc.to_string());
}

#[test]
fn p12_ac2_ac3_a_soak_record_passes_only_clean_and_long_enough() {
    let dir = tempfile::tempdir().unwrap();
    let (m, x) = (soak_doc(1800, true), soak_doc(1800, false));
    write_soaks(dir.path(), &m, &x);
    assert!(soak(dir.path(), 1800, 5.0).is_ok());

    let cases: [(&str, &[&str], Value, &str); 7] = [
        ("seconds", &[], json!(300), "ran 300 s"),
        ("errors", &[], json!(2), "2 cached-tenant errors"),
        (
            "new_tenants",
            &["other_503"],
            json!(1),
            "outside the outage",
        ),
        (
            "new_tenants",
            &["outage_503"],
            json!(0),
            "no new tenant saw the outage",
        ),
        (
            "memory",
            &["envoy"],
            json!({"growth_pct": 5.0}),
            "envoy memory grew 5.0%",
        ),
        (
            "capture",
            &["gap_total"],
            json!(1),
            "capture gap_total is 1",
        ),
        ("capture", &["published"], json!(9), "published 9 of 10"),
    ];
    for (top, inner, value, want) in cases {
        let mut bad = m.clone();
        match inner {
            [] => bad[top] = value,
            [k] => bad[top][*k] = value,
            _ => unreachable!(),
        }
        write_soaks(dir.path(), &bad, &x);
        let err = soak(dir.path(), 1800, 5.0).unwrap_err();
        assert!(err.contains(want), "{want}: {err}");
    }

    let mut no_mem = x.clone();
    no_mem["memory"] = json!({});
    write_soaks(dir.path(), &m, &no_mem);
    assert!(
        soak(dir.path(), 1800, 5.0)
            .unwrap_err()
            .contains("no memory")
    );
}

#[test]
fn the_cold_storm_must_call_the_resolver_exactly_once() {
    let dir = tempfile::tempdir().unwrap();
    write(
        dir.path(),
        COLD_STORM,
        &json!({"requests": 1000, "resolver_calls": 1}).to_string(),
    );
    assert!(cold_storm(dir.path(), 1).is_ok());
    write(
        dir.path(),
        COLD_STORM,
        &json!({"requests": 1000, "resolver_calls": 2}).to_string(),
    );
    assert!(
        cold_storm(dir.path(), 1)
            .unwrap_err()
            .contains("2 resolver call(s)")
    );
    write(
        dir.path(),
        COLD_STORM,
        &json!({"requests": 10, "resolver_calls": 1}).to_string(),
    );
    assert!(cold_storm(dir.path(), 1).is_err());
}
