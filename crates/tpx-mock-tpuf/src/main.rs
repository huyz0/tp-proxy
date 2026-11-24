//! Mock turbopuffer server built from the OpenAPI spec.
//!
//! Built in P02. Until then the binary exists so the dependency graph and
//! coverage gate have something to check, and it refuses to run.

use std::process::ExitCode;

fn main() -> ExitCode {
    eprintln!("tpx-mock-tpuf: not implemented yet, built in P02");
    ExitCode::from(2)
}
