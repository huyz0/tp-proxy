//! The binary's command line (P18, L13 of the review).

// A failed spawn is a failed test.
#![allow(clippy::unwrap_used)]

/// P18-AC8: `--help` prints the usage and exits 0, before reading any
/// config or binding anything.
#[test]
fn p18_ac8_help_prints_usage_and_exits_0() {
    for flag in ["--help", "-h"] {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_tpx-extproc"))
            .arg(flag)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(0), "{flag}");
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert!(stdout.contains("usage: tpx-extproc"), "{stdout}");
    }
}
