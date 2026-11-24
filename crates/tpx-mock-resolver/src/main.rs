//! Prefix-driven mock resolver over a Unix socket.
//!
//! Built in P05. Until then the binary exists so the dependency graph and
//! coverage gate have something to check, and it refuses to run.

use std::process::ExitCode;

fn main() -> ExitCode {
    eprintln!("tpx-mock-resolver: not implemented yet, built in P05");
    ExitCode::from(2)
}
