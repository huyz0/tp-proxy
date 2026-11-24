//! ext_proc backend over the same filter brain.
//!
//! Built in P11. Until then the binary exists so the dependency graph and
//! coverage gate have something to check, and it refuses to run.

use std::process::ExitCode;

fn main() -> ExitCode {
    eprintln!("tpx-extproc: not implemented yet, built in P11");
    ExitCode::from(2)
}
