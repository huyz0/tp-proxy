//! Tests for `e2e.rs`, kept apart to hold both files under the size budget.

use super::*;
use std::cell::RefCell;

fn record<'a>(
    log: &'a RefCell<Vec<String>>,
) -> (
    impl Fn(&str) -> Outcome + 'a,
    impl Fn(&[&str], Envs<'_>) -> Outcome + 'a,
) {
    (
        move |i: &str| {
            log.borrow_mut().push(format!("image {i}"));
            Ok(())
        },
        move |a: &[&str], e: Envs<'_>| {
            let env: String = e.iter().map(|(k, v)| format!("{k}={v} ")).collect();
            log.borrow_mut().push(format!("{env}cargo {}", a.join(" ")));
            Ok(())
        },
    )
}

#[test]
fn p02_ac7_without_docker_e2e_fails_before_running_anything() {
    let log = RefCell::new(Vec::new());
    let (image, cargo) = record(&log);
    let env = Env {
        docker: &|| Err("no `docker` on PATH".into()),
        image: &image,
        cargo: &cargo,
        list: &|_, _| Ok(String::new()),
    };
    let err = run(&["mocks"], &env).unwrap_err();
    assert!(err.contains("Docker is not available"), "{err}");
    assert!(err.contains("no `docker` on PATH"), "{err}");
    assert!(err.contains("never pass without one"), "{err}");
    assert!(log.borrow().is_empty(), "ran {:?}", log.borrow());
}

#[test]
fn a_tier_builds_its_images_then_runs_its_ignored_tests() {
    let log = RefCell::new(Vec::new());
    let (image, cargo) = record(&log);
    let env = Env {
        docker: &|| Ok(()),
        image: &image,
        cargo: &cargo,
        list: &|_, _| Ok(String::new()),
    };
    run(&["perf", "--no-build"], &env).unwrap();
    assert_eq!(
        log.borrow().last().map(String::as_str),
        Some("cargo test -p tpx-testkit --test perf -- --ignored --test-threads=1"),
        "latency tests run one at a time"
    );
    run(&["capacity", "--no-build"], &env).unwrap();
    assert_eq!(
        log.borrow().last().map(String::as_str),
        Some("cargo test --release -p tpx-testkit --test capacity -- --ignored --test-threads=1"),
        "the load generator is built optimised"
    );
    log.borrow_mut().clear();
    run(&["mocks"], &env).unwrap();
    assert_eq!(
        *log.borrow(),
        [
            "image minifugu",
            "image mock-tpuf",
            "cargo test -p tpx-testkit --test mocks -- --ignored"
        ]
    );
    log.borrow_mut().clear();
    run(&["--no-build"], &env).unwrap();
    assert_eq!(log.borrow().len(), TIERS.len());
    assert!(log.borrow().iter().all(|l| l.starts_with("cargo")));
}

#[test]
fn p11_ac1_the_shared_tiers_run_on_the_extproc_backend() {
    let log = RefCell::new(Vec::new());
    let (image, cargo) = record(&log);
    let env = Env {
        docker: &|| Ok(()),
        image: &image,
        cargo: &cargo,
        list: &|_, _| Ok(String::new()),
    };
    run(&["read", "--backend", "extproc"], &env).unwrap();
    assert_eq!(
        *log.borrow(),
        [
            "image extproc",
            "image mock-resolver",
            "image minifugu",
            "image mock-tpuf",
            "TPX_BACKEND=extproc cargo test -p tpx-testkit --test read -- --ignored"
        ]
    );
    // With no tier named, only the tiers that run a data plane.
    log.borrow_mut().clear();
    run(&["--no-build", "--backend", "extproc"], &env).unwrap();
    let ran = log.borrow();
    assert!(ran.iter().all(|l| l.starts_with("TPX_BACKEND=extproc")));
    assert!(!ran.iter().any(|l| l.contains("--test mocks")), "{ran:?}");
    drop(ran);
    let err = run(&["--backend"], &env).unwrap_err();
    assert!(err.contains("needs a value"), "{err}");
    let err = run(&["--backend", "wasm"], &env).unwrap_err();
    assert!(err.contains("unknown backend `wasm`"), "{err}");
}

#[test]
fn failures_and_unknown_tiers_are_reported() {
    let env = Env {
        docker: &|| Ok(()),
        image: &|_| Ok(()),
        cargo: &|_, _| Err("1 test failed".into()),
        list: &|_, _| Ok(String::new()),
    };
    let err = run(&["capture"], &env).unwrap_err();
    assert_eq!(err, "e2e capture: 1 test failed");
    let err = run(&["nope"], &env).unwrap_err();
    assert!(
        err.contains("unknown tier `nope`")
            && err.contains(
                "mocks, read, perf, write, isolation, extproc, capture, scale, replay, docs, capacity"
            ),
        "{err}"
    );
    let env = Env {
        docker: &|| Ok(()),
        image: &|i| Err(format!("{i} failed")),
        cargo: &|_, _| Ok(()),
        list: &|_, _| Ok(String::new()),
    };
    assert_eq!(run(&["mocks"], &env).unwrap_err(), "minifugu failed");
}

#[test]
fn every_tier_names_a_real_test_target_and_known_images() {
    let root = crate::proc::workspace_root();
    for t in TIERS {
        let file = root
            .join("crates")
            .join(t.package)
            .join("tests")
            .join(format!("{}.rs", t.test));
        assert!(file.is_file(), "{}", file.display());
        for i in t.images {
            assert!(
                crate::images::find(i).is_ok()
                    || crate::images::SERVICES.iter().any(|s| s.name == *i),
                "{i}"
            );
        }
    }
}

/// A tier whose target holds no ignored test would pass with nothing
/// run, and one with an unignored test would need Docker in tier 1.
#[test]
fn every_tier_target_holds_only_ignored_tests_and_at_least_one() {
    let root = crate::proc::workspace_root();
    for t in TIERS {
        let file = root
            .join("crates")
            .join(t.package)
            .join("tests")
            .join(format!("{}.rs", t.test));
        let text = std::fs::read_to_string(&file).unwrap();
        let tests = text.matches("#[tokio::test").count() + text.matches("#[test]").count();
        let ignored = text.matches("#[ignore = \"docker").count();
        assert!(tests > 0, "{}: no tests", file.display());
        assert_eq!(
            tests,
            ignored,
            "{}: every test is a Docker test",
            file.display()
        );
    }
}

#[test]
fn docker_probe_fails_cleanly_when_docker_is_missing_or_down() {
    // Whatever this machine has, the probe answers without panicking,
    // and a failure names its cause.
    if let Err(e) = docker_available(Path::new(".")) {
        assert!(!e.is_empty());
    }
}

#[test]
fn p12_ac4_prove_mode_runs_every_prove_test_and_fails_on_none_run() {
    let log = RefCell::new(Vec::new());
    let (image, cargo) = record(&log);
    let list = |a: &[&str], _: Envs<'_>| -> Result<String, String> {
        // Two tiers hold prove tests.
        Ok(match a[4] {
            "isolation" => "prove_isolation: test\n\n1 test, 0 benchmarks\n".into(),
            "capture" => "prove_kafka: test\nprove_logs: test\n".into(),
            _ => "0 tests, 0 benchmarks\n".into(),
        })
    };
    let env = Env {
        docker: &|| Ok(()),
        image: &image,
        cargo: &cargo,
        list: &list,
    };
    run(&["--prove", "--no-build"], &env).unwrap();
    assert_eq!(
        *log.borrow(),
        [
            "cargo test -p tpx-testkit --test isolation -- --ignored prove_",
            "cargo test -p tpx-testkit --test capture -- --ignored prove_",
        ]
    );
    let none = |_: &[&str], _: Envs<'_>| Ok("0 tests\n".to_owned());
    let env = Env {
        docker: &|| Ok(()),
        image: &image,
        cargo: &cargo,
        list: &none,
    };
    let err = run(&["--prove", "mocks"], &env).unwrap_err();
    assert!(err.contains("nothing was proved"), "{err}");
}

/// P17-AC6: every pull request runs the tiers that hold tenant isolation,
/// credential stripping and capture, on both backends, and their prove
/// controls; each tier named is one `xtask e2e` knows.
#[test]
fn p17_ac6_pull_requests_run_the_isolation_credential_and_capture_tiers() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let ci = std::fs::read_to_string(root.join(".github/workflows/ci.yml")).unwrap();
    assert!(ci.contains("  pull_request:"));
    let e2e = &ci[ci.find("\n  e2e:").unwrap()..];
    let runs: Vec<&str> = e2e
        .lines()
        .filter_map(|l| l.trim().strip_prefix("- ").filter(|t| !t.contains(':')))
        .collect();
    for want in [
        "read write isolation",
        "read write isolation --backend extproc",
        "capture",
        "capture --backend extproc",
        "read write isolation capture --prove",
    ] {
        assert!(runs.contains(&want), "{want} missing from {runs:?}");
    }
    for tier in runs
        .iter()
        .flat_map(|r| r.split(' '))
        .filter(|t| !t.starts_with("--") && *t != "extproc")
    {
        assert!(TIERS.iter().any(|t| t.name == tier), "{tier} is not a tier");
    }
    assert!(e2e.contains("run: cargo xtask e2e ${{ matrix.tiers }}"));
}
