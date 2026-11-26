//! The binary refuses to start without a usable config, and says why.

// The helper is part of each test: a failed spawn is a failed test.
#![allow(clippy::unwrap_used)]

use std::process::Command;

fn run(args: &[&str]) -> (Option<i32>, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_tpx-bridge"))
        .args(args)
        .output()
        .unwrap();
    (out.status.code(), String::from_utf8(out.stderr).unwrap())
}

#[test]
fn without_a_config_it_prints_usage_and_exits_2() {
    let (code, err) = run(&[]);
    assert_eq!(code, Some(2));
    assert!(err.contains("usage: tpx-bridge --config <file>"), "{err}");
}

#[test]
fn a_missing_or_bad_config_file_is_named() {
    let (code, err) = run(&["--config", "/nonexistent/bridge.json"]);
    assert_eq!(code, Some(2));
    assert!(err.contains("config /nonexistent/bridge.json"), "{err}");
    let dir = tempfile::tempdir().unwrap();
    let bad = dir.path().join("b.json");
    std::fs::write(&bad, r#"{"join_timeout_ms":0}"#).unwrap();
    let (code, err) = run(&["--config", bad.to_str().unwrap()]);
    assert_eq!(code, Some(2));
    assert!(err.contains("positive"), "{err}");
}

/// P18-AC8: `--help` prints the usage and exits 0, before reading any
/// config or binding anything.
#[test]
fn p18_ac8_help_prints_usage_and_exits_0() {
    for flag in ["--help", "-h"] {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_tpx-bridge"))
            .arg(flag)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(0), "{flag}");
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert!(stdout.contains("usage: tpx-bridge"), "{stdout}");
    }
}
