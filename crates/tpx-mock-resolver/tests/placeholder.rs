//! The placeholder binary must refuse to run rather than pretend to work.

use std::process::Command;

#[test]
fn placeholder_binary_refuses_to_run_and_names_its_phase() {
    let out = Command::new(env!("CARGO_BIN_EXE_tpx-mock-resolver"))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("P05"), "stderr was: {stderr}");
}
