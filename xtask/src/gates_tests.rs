//! Tests for `gates.rs`, kept apart to hold both files under the size budget.

use super::*;
use crate::proc::testutil::write;

const ADR: &str = "# T\n\nStatus: Accepted\n\n## Context\n## Decision\n## Consequences\n## Alternatives rejected\n";

#[test]
fn an_undefined_phase_fails_and_names_where_to_define_it() {
    let err = run(
        Path::new("."),
        "P42",
        &|_| Ok(()),
        &|_, _| Ok(()),
        &|_, _| Ok(()),
    )
    .unwrap_err();
    assert!(err.contains("xtask/src/gate_table.rs"), "{err}");
}

#[test]
fn p00_gate_runs_every_check_and_stops_at_the_first_failure() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    assert!(
        run(
            d,
            "P00",
            &|_| Err("ci red".into()),
            &|_, _| Ok(()),
            &|_, _| Ok(())
        )
        .unwrap_err()
        .contains("ci red")
    );
    let err = run(d, "P00", &|_| Ok(()), &|_, _| Ok(()), &|_, _| Ok(())).unwrap_err();
    assert!(
        err.contains("no spec under docs/specs/ lists a P00-ACN id"),
        "{err}"
    );
    write(d, "docs/specs/P00-x/spec.md", "- **P00-AC1** Given x.\n");
    write(d, "xtask/src/lib.rs", "/// P00-AC1\n#[test]\nfn x() {}\n");
    assert!(
        run(d, "P00", &|_| Ok(()), &|_, _| Ok(()), &|_, _| Ok(()))
            .unwrap_err()
            .contains("expected at least 15")
    );
    for i in 1..=15 {
        write(d, &format!("docs/decisions/{i:04}-t.md"), ADR);
    }
    assert!(
        run(d, "P00", &|_| Ok(()), &|_, _| Ok(()), &|_, _| Ok(()))
            .unwrap_err()
            .contains("tdd/SKILL.md is missing")
    );
    for s in ["tdd", "spec", "adr", "next-task", "review"] {
        write(
            d,
            &format!(".agents/skills/{s}/SKILL.md"),
            &format!("---\nname: {s}\ndescription: Use it.\n---\n# x\n"),
        );
    }
    run(d, "P00", &|_| Ok(()), &|_, _| Ok(()), &|_, _| Ok(())).unwrap();
}

#[test]
fn p03_gate_needs_coverage_trace_and_recorded_benches() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let covered = std::cell::RefCell::new(Vec::new());
    let cov = |_: &Path, c: &str| {
        covered.borrow_mut().push(c.to_owned());
        Ok(())
    };
    write(d, "docs/specs/P03-x/spec.md", "- **P03-AC1** Given x.\n");
    write(
        d,
        "crates/tpx-route/src/lib.rs",
        "/// P03-AC1\n#[test]\nfn x() {}\n",
    );
    let err = run(d, "P03", &|_| Ok(()), &cov, &|_, _| Ok(())).unwrap_err();
    assert!(err.contains("instructions.json is missing"), "{err}");
    assert_eq!(*covered.borrow(), ["tpx-core", "tpx-route"]);
    let Some((_, checks)) = GATES.iter().find(|(p, _)| *p == "P03") else {
        panic!("P03 has a gate row")
    };
    let Check::Benches(cases) = checks[3] else {
        panic!("P03's fourth check is the bench record")
    };
    let counts = cases.iter().map(|c| ((*c).to_owned(), 1)).collect();
    write(
        d,
        crate::bench::RECORD,
        &crate::bench::record(&counts, "v", "r"),
    );
    run(d, "P03", &|_| Ok(()), &cov, &|_, _| Ok(())).unwrap();
}

#[test]
fn p04_gate_checks_budgets_before_the_long_fuzz_run() {
    let Some((_, checks)) = GATES.iter().find(|(p, _)| *p == "P04") else {
        panic!("P04 has a gate row")
    };
    assert!(matches!(checks.last(), Some(Check::Fuzz(600))));
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    write(d, "docs/specs/P04-x/spec.md", "- **P04-AC1** Given x.\n");
    write(
        d,
        "crates/tpx-json/src/lib.rs",
        "/// P04-AC1\n#[test]\nfn x() {}\n",
    );
    let Check::Benches(cases) = checks[3] else {
        panic!("P04's fourth check is the bench record")
    };
    let over = cases.iter().map(|c| ((*c).to_owned(), 1_000_000)).collect();
    write(
        d,
        crate::bench::RECORD,
        &crate::bench::record(&over, "v", "r"),
    );
    let err = run(d, "P04", &|_| Ok(()), &|_, _| Ok(()), &|_, _| Ok(())).unwrap_err();
    assert!(
        err.contains("scan_vectors_per_kib: 1000000 instructions"),
        "{err}"
    );
}

#[test]
fn p01_gate_needs_19_adrs_with_0016_to_0019_accepted_and_measured() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    for i in 1..=19 {
        write(d, &format!("docs/decisions/{i:04}-t.md"), ADR);
    }
    let err = run(d, "P01", &|_| Ok(()), &|_, _| Ok(()), &|_, _| Ok(())).unwrap_err();
    assert!(
        err.contains("0016-t.md: names no `Measured result`"),
        "{err}"
    );
    let measured_adr = format!("{ADR}Measured result: 1 ms.\n");
    for i in 16..=19 {
        write(d, &format!("docs/decisions/{i:04}-t.md"), &measured_adr);
    }
    write(
        d,
        "docs/decisions/0019-t.md",
        &measured_adr.replace("Accepted", "Proposed"),
    );
    let err = run(d, "P01", &|_| Ok(()), &|_, _| Ok(()), &|_, _| Ok(())).unwrap_err();
    assert!(err.contains("0019-t.md: not `Status: Accepted`"), "{err}");
    write(d, "docs/decisions/0019-t.md", &measured_adr);
    run(d, "P01", &|_| Ok(()), &|_, _| Ok(()), &|_, _| Ok(())).unwrap();
    assert!(
        measured(d, &["0042"])
            .unwrap_err()
            .contains("ADR 0042 is missing")
    );
}

#[test]
fn adrs_must_be_numbered_without_gaps_and_complete() {
    let dir = tempfile::tempdir().unwrap();
    write(dir.path(), "docs/decisions/0001-a.md", ADR);
    write(dir.path(), "docs/decisions/0003-c.md", "# C\n## Context\n");
    write(dir.path(), "docs/decisions/README.md", "index");
    let err = adrs(dir.path(), 1).unwrap_err();
    assert!(err.contains("0003-c.md: expected number 0002-"), "{err}");
    assert!(err.contains("0003-c.md: no `Status:` line"), "{err}");
    assert!(
        err.contains("0003-c.md: missing `## Consequences`"),
        "{err}"
    );
    assert!(!err.contains("0001-a.md"), "{err}");
}

#[test]
fn skill_frontmatter_rules() {
    let ok = "---\nname: next-task\ndescription: Pick work.\n---\n";
    assert!(frontmatter(ok, "next-task").is_ok());
    assert!(
        frontmatter("# no frontmatter", "x")
            .unwrap_err()
            .contains("start")
    );
    assert!(
        frontmatter("---\nname: x\n", "x")
            .unwrap_err()
            .contains("closed")
    );
    assert!(
        frontmatter("---\ndescription: d\n---\n", "x")
            .unwrap_err()
            .contains("no `name:`")
    );
    assert!(
        frontmatter("---\nname: Next_Task\ndescription: d\n---\n", "Next_Task")
            .unwrap_err()
            .contains("lowercase")
    );
    assert!(
        frontmatter("---\nname: a\ndescription: d\n---\n", "b")
            .unwrap_err()
            .contains("directory")
    );
    assert!(
        frontmatter("---\nname: a\n---\n", "a")
            .unwrap_err()
            .contains("no `description:`")
    );
    assert!(
        frontmatter("---\nname: a\ndescription: <x>\n---\n", "a")
            .unwrap_err()
            .contains("angle")
    );
}

#[test]
fn p02_gate_measures_both_crates_runs_the_mocks_tier_and_traces() {
    use std::cell::RefCell;
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let calls = RefCell::new(Vec::new());
    let cov = |_: &Path, c: &str| {
        calls.borrow_mut().push(format!("coverage {c}"));
        Ok(())
    };
    let e2e = |_: &Path, t: &str| {
        calls.borrow_mut().push(format!("e2e {t}"));
        Ok(())
    };
    let err = run(d, "P02", &|_| Ok(()), &cov, &e2e).unwrap_err();
    assert!(err.contains("P02-ACN"), "{err}");
    assert_eq!(
        *calls.borrow(),
        [
            "coverage tpx-mock-tpuf",
            "coverage tpx-testkit",
            "e2e mocks"
        ]
    );
    write(d, "docs/specs/P02-x/spec.md", "- **P02-AC7** Given x.\n");
    write(d, "xtask/src/lib.rs", "#[test]\nfn p02_ac7_x() {}\n");
    run(d, "P02", &|_| Ok(()), &cov, &e2e).unwrap();
    let red = |_: &Path, _: &str| Err("docker is down".to_owned());
    let err = run(d, "P02", &|_| Ok(()), &cov, &red).unwrap_err();
    assert_eq!(err, "docker is down");
}

#[test]
fn p05_gate_needs_a_frozen_proto_coverage_and_integration_tests() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let proto = "proto/tpx/resolver/v1/resolver.proto";
    let err = run(d, "P05", &|_| Ok(()), &|_, _| Ok(()), &|_, _| Ok(())).unwrap_err();
    assert!(err.contains("resolver.proto"), "{err}");
    write(
        d,
        proto,
        "// FROZEN: tpx.resolver.v1\nsyntax = \"proto3\";\n",
    );
    let err = run(d, "P05", &|_| Ok(()), &|_, _| Ok(()), &|_, _| Ok(())).unwrap_err();
    assert!(err.contains("field number is never reused"), "{err}");
    // The rules must come before `syntax`, not anywhere in the file.
    let rules = "// field number is never reused\n// zero value of every field is the safe default\n// is a new package\n";
    write(
        d,
        proto,
        &format!("// FROZEN: v1\nsyntax = \"proto3\";\n{rules}"),
    );
    assert!(run(d, "P05", &|_| Ok(()), &|_, _| Ok(()), &|_, _| Ok(())).is_err());
    write(
        d,
        proto,
        &format!("// FROZEN: v1\n{rules}syntax = \"proto3\";\n"),
    );
    let err = run(d, "P05", &|_| Ok(()), &|_, _| Ok(()), &|_, _| Ok(())).unwrap_err();
    assert!(err.contains("P05-ACN"), "{err}");
    write(d, "docs/specs/P05-x/spec.md", "- **P05-AC1** Given x.\n");
    write(
        d,
        "crates/tpx-resolver/src/lib.rs",
        "/// P05-AC1\n#[test]\nfn x() {}\n",
    );
    let covered = std::cell::RefCell::new(Vec::new());
    let cov = |_: &Path, c: &str| {
        covered.borrow_mut().push(c.to_owned());
        Ok(())
    };
    // No workspace here, so the integration step's cargo run fails, and the
    // gate with it: it cannot pass without running them.
    let err = run(d, "P05", &|_| Ok(()), &cov, &|_, _| Ok(())).unwrap_err();
    assert!(err.contains("--features integration"), "{err}");
    assert_eq!(*covered.borrow(), ["tpx-resolver"]);
}

#[test]
fn the_real_proto_is_frozen() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    frozen_proto(&root, "proto/tpx/resolver/v1/resolver.proto").unwrap();
}

#[test]
fn p06_gate_needs_cache_coverage_trace_and_the_hit_bench() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let covered = std::cell::RefCell::new(Vec::new());
    let cov = |_: &Path, c: &str| {
        covered.borrow_mut().push(c.to_owned());
        Ok(())
    };
    let err = run(d, "P06", &|_| Ok(()), &cov, &|_, _| Ok(())).unwrap_err();
    assert!(err.contains("P06-ACN"), "{err}");
    assert_eq!(*covered.borrow(), ["tpx-cache"]);
    write(d, "docs/specs/P06-x/spec.md", "- **P06-AC1** Given x.\n");
    write(
        d,
        "crates/tpx-cache/src/lib.rs",
        "/// P06-AC1\n#[test]\nfn x() {}\n",
    );
    let only_hit = [("cache_hit".to_owned(), 1)].into_iter().collect();
    write(
        d,
        crate::bench::RECORD,
        &crate::bench::record(&only_hit, "v", "r"),
    );
    let err = run(d, "P06", &|_| Ok(()), &cov, &|_, _| Ok(())).unwrap_err();
    assert!(err.contains("no count for: cache_miss"), "{err}");
    let both = [("cache_hit".to_owned(), 1), ("cache_miss".to_owned(), 1)]
        .into_iter()
        .collect();
    write(
        d,
        crate::bench::RECORD,
        &crate::bench::record(&both, "v", "r"),
    );
    run(d, "P06", &|_| Ok(()), &cov, &|_, _| Ok(())).unwrap();
}

#[test]
fn p07_judges_the_hit_budgets_after_the_perf_tier_writes_them() {
    let Some((_, checks)) = GATES.iter().find(|(p, _)| *p == "P07") else {
        panic!("P07 has a gate row")
    };
    let e2e = checks
        .iter()
        .position(|c| matches!(c, Check::E2e(t) if t.contains(&"perf")));
    let legs = checks.iter().position(|c| {
        matches!(
            c,
            Check::ThreeLeg {
                p50_us: 300,
                p99_us: 1_000
            }
        )
    });
    assert!(e2e.is_some() && e2e < legs, "{checks:?}");
}

#[test]
fn p08_judges_the_cmek_budget_after_the_write_tier_records_it() {
    let Some((_, checks)) = GATES.iter().find(|(p, _)| *p == "P08") else {
        panic!("P08 has a gate row")
    };
    let e2e = checks.iter().position(
        |c| matches!(c, Check::E2e(t) if t.contains(&"write") && t.contains(&"isolation")),
    );
    let cmek = checks
        .iter()
        .position(|c| matches!(c, Check::CmekWrite { p50_us: 500 }));
    assert!(e2e.is_some() && e2e < cmek, "{checks:?}");
}

#[test]
fn p11_compares_the_backends_after_both_perf_tiers_and_needs_both_records() {
    let checks = GATES.iter().find(|(p, _)| *p == "P11").unwrap().1;
    let e2e = checks.iter().position(|c| {
        matches!(c, Check::E2e(t) if t.contains(&"perf --backend extproc") && t.contains(&"perf"))
    });
    let cmp = checks
        .iter()
        .position(|c| matches!(c, Check::BackendComparison));
    assert!(e2e.is_some() && e2e < cmp, "{checks:?}");
    let dir = tempfile::tempdir().unwrap();
    let rec =
        |leg| format!(r#"{{"envoy":{{"p50_us":9,"p99_us":9}},"{leg}":{{"p50_us":9,"p99_us":9}}}}"#);
    write(dir.path(), crate::bench::THREE_LEG, &rec("module"));
    let err = backend_comparison(dir.path()).unwrap_err();
    assert!(err.contains("three-leg-extproc.json is missing"), "{err}");
    write(dir.path(), crate::bench::THREE_LEG_EXTPROC, &rec("extproc"));
    assert!(backend_comparison(dir.path()).is_ok());
}

#[path = "gates_previous_tests.rs"]
mod previous;
