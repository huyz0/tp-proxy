//! Docker harness helpers, the turbopuffer test client and the resolver fake.
//!
//! - [`services`]: what each test container is (image, port, environment,
//!   readiness), as plain data that tier 1 checks.
//! - [`containers`]: starting a [`services::Service`] on a private Docker
//!   [`Network`] through the `docker` CLI and waiting until it answers.
//! - [`client`]: [`TpufClient`], a thin reqwest client for the turbopuffer
//!   API and the mock's `/_mock/*` routes.
//! - [`envoy`]: bootstraps for a stock Envoy in front of a test upstream.
//! - [`scan`]: [`assert_absent`], the secret scan over captured logs.
//! - [`resolver`]: the mock resolver's prefix behaviours (P05), shared by the
//!   `tpx-mock-resolver` binary.
//! - [`FakeResolver`]: an in-memory `Resolver` answering from that table.
//! - [`InMemoryProducer`]: an in-memory capture `Producer` (P09).
//!
//! `FakeActions` lives beside its trait in `tpx-filter` (P07). Docker tests are `#[ignore]`d and run through `cargo xtask e2e`,
//! which fails when Docker is absent.

pub mod client;
pub mod containers;
mod deploy_yaml;
pub mod envoy;
mod extproc_yaml;
mod fake_resolver;
mod module_capture;
mod module_yaml;
mod producer;
pub mod resolver;
pub mod scan;
pub mod services;
mod wait;
mod yaml_limits;

pub use client::{Reply, Request, TpufClient, Transport};
pub use containers::{Network, Running, create, network_name, start};
pub use fake_resolver::FakeResolver;
pub use producer::InMemoryProducer;
pub use scan::assert_absent;
pub use services::Service;
