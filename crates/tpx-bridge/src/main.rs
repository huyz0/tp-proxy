//! Capture bridge: mirror and access-log join, spool, Kafka producer.
//!
//! Built in P09. Until then the binary exists so the dependency graph and
//! coverage gate have something to check, and it refuses to run.

use std::process::ExitCode;

fn main() -> ExitCode {
    eprintln!("tpx-bridge: not implemented yet, built in P09");
    ExitCode::from(2)
}
