//! The binary refuses a bad configuration before binding anything.

use std::process::Command;

#[test]
fn a_bad_variable_exits_2_and_names_it() {
    let out = Command::new(env!("CARGO_BIN_EXE_tpx-mock-tpuf"))
        .env("MOCK_LATENCY_MS", "soon")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("MOCK_LATENCY_MS"), "stderr was: {stderr}");
}

/// P18-AC8: `--help` prints the usage and exits 0, before reading any
/// config or binding anything.
#[test]
fn p18_ac8_help_prints_usage_and_exits_0() {
    for flag in ["--help", "-h"] {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_tpx-mock-tpuf"))
            .arg(flag)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(0), "{flag}");
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert!(stdout.contains("usage: tpx-mock-tpuf"), "{stdout}");
    }
}
