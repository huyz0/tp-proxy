//! Fakes, Docker harness helpers and golden fixtures for tests.
//!
//! - [`resolver`]: the mock resolver's prefix behaviours (P05), shared by the
//!   `tpx-mock-resolver` binary.
//! - [`FakeResolver`]: an in-memory `Resolver` answering from that table.
//!
//! The Docker harness lands in P02.

mod fake_resolver;
pub mod resolver;

pub use fake_resolver::FakeResolver;
