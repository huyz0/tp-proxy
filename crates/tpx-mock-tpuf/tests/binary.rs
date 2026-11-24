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
