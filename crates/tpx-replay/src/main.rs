//! Replayer: consumes captured mutations and re-sends them through the proxy.
//!
//! Built in P10. Until then the binary exists so the dependency graph and
//! coverage gate have something to check, and it refuses to run.

use std::process::ExitCode;

fn main() -> ExitCode {
    eprintln!("tpx-replay: not implemented yet, built in P10");
    ExitCode::from(2)
}
