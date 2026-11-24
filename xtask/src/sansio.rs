//! `xtask sans-io`: library crates hold logic, not I/O. No socket type and no
//! read of the real clock appear in the pure crates, so their tests need no
//! runtime, no port and no sleep.

use std::path::Path;

use crate::proc::{Outcome, read, rel, rust_sources};

/// The pure crates. I/O shells (`tpx-resolver`, the binaries) are not listed.
pub const PURE: &[&str] = &[
    "tpx-core",
    "tpx-route",
    "tpx-json",
    "tpx-cache",
    "tpx-filter",
];

/// Text that means a socket or the real clock.
pub const BANNED: &[&str] = &[
    "Instant::now",
    "SystemTime::now",
    "tokio::net",
    "std::net",
    "TcpStream",
    "TcpListener",
    "UdpSocket",
    "UnixStream",
    "UnixListener",
    "UnixDatagram",
    "tokio::time::sleep",
    "std::thread::sleep",
];

/// The one way to keep a banned token: a marker on the same line with a reason,
/// for the single sanctioned `SystemClock` in `tpx-core`. Review watches it.
pub const ALLOW_MARKER: &str = "// sans-io: allow(";

/// Check the pure crates under `root/crates`.
pub fn check(root: &Path) -> Outcome {
    let mut hits = Vec::new();
    for krate in PURE {
        for path in rust_sources(&root.join("crates").join(krate)) {
            for (n, line) in read(&path)?.lines().enumerate() {
                if line.contains(ALLOW_MARKER) {
                    continue;
                }
                let code = line.split("//").next().unwrap_or_default();
                if let Some(token) = BANNED.iter().find(|t| code.contains(**t)) {
                    hits.push(format!("  {}:{}: `{token}`", rel(root, &path), n + 1));
                }
            }
        }
    }
    if hits.is_empty() {
        println!("sans-io: pure crates name no socket and read no real clock");
        Ok(())
    } else {
        Err(format!(
            "sans-io: pure crates must not name a socket or read the real clock; inject a Clock or move the I/O to a shell crate:\n{}",
            hits.join("\n")
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proc::testutil::write;

    /// P00-AC2: a library crate calling `Instant::now()` or naming
    /// `tokio::net::TcpStream` fails `xtask ci`, naming the file.
    #[test]
    fn p00_ac2_clock_or_socket_in_a_library_crate_fails_naming_the_file() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "crates/tpx-core/src/lib.rs",
            "fn t() { let _ = std::time::Instant::now(); }\n",
        );
        write(
            dir.path(),
            "crates/tpx-cache/src/io.rs",
            "use tokio::net::TcpStream;\n",
        );
        let err = check(dir.path()).unwrap_err();
        assert!(
            err.contains("crates/tpx-core/src/lib.rs:1: `Instant::now`"),
            "{err}"
        );
        assert!(
            err.contains("crates/tpx-cache/src/io.rs:1: `tokio::net`"),
            "{err}"
        );
    }

    #[test]
    fn comments_shells_and_marked_lines_pass() {
        let dir = tempfile::tempdir().unwrap();
        write(
            dir.path(),
            "crates/tpx-core/src/lib.rs",
            "// never call Instant::now here\n",
        );
        write(
            dir.path(),
            "crates/tpx-core/src/clock.rs",
            "let n = Instant::now(); // sans-io: allow(the one SystemClock)\n",
        );
        write(
            dir.path(),
            "crates/tpx-resolver/src/lib.rs",
            "use tokio::net::UnixStream;\n",
        );
        assert!(check(dir.path()).is_ok());
    }
}
