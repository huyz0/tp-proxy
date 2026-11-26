//! The binary refuses bad arguments and reports a socket it cannot bind,
//! before opening any port.

use std::process::Command;

fn run(args: &[&str]) -> std::io::Result<(Option<i32>, String)> {
    let out = Command::new(env!("CARGO_BIN_EXE_tpx-mock-resolver"))
        .args(args)
        .output()?;
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    Ok((out.status.code(), stderr))
}

#[test]
fn a_bad_argument_prints_usage_and_exits_2() {
    let (code, stderr) = run(&["--port", "1"]).unwrap();
    assert_eq!(code, Some(2));
    assert!(stderr.contains("unknown argument --port"), "{stderr}");
    assert!(stderr.contains("usage: tpx-mock-resolver"), "{stderr}");
}

#[test]
fn an_unbindable_socket_fails_before_the_side_port_opens() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("missing/r.sock");
    let (code, stderr) = run(&[
        "--socket",
        socket.to_str().unwrap(),
        "--calls-addr",
        "127.0.0.1:0",
    ])
    .unwrap();
    assert_eq!(code, Some(1), "{stderr}");
    assert!(stderr.starts_with("tpx-mock-resolver: "), "{stderr}");
}

#[test]
fn an_unbindable_side_address_fails_after_the_socket() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("r.sock");
    // 192.0.2.0/24 is TEST-NET-1: never a local address, so bind fails
    // without opening anything.
    let (code, stderr) = run(&[
        "--socket",
        socket.to_str().unwrap(),
        "--calls-addr",
        "192.0.2.1:9",
    ])
    .unwrap();
    assert_eq!(code, Some(1), "{stderr}");
    assert!(socket.exists(), "the socket was bound first");
}

/// P18-AC8: `--help` prints the usage and exits 0, before reading any
/// config or binding anything.
#[test]
fn p18_ac8_help_prints_usage_and_exits_0() {
    for flag in ["--help", "-h"] {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_tpx-mock-resolver"))
            .arg(flag)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(0), "{flag}");
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert!(stdout.contains("usage: tpx-mock-resolver"), "{stdout}");
    }
}
