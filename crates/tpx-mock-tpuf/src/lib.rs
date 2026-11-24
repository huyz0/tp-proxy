//! Mock turbopuffer server built from the OpenAPI spec.
//!
//! In-memory namespaces behind every route the proxy forwards, with request
//! bodies validated against the checked-in `openapi.yml`, CMEK and encryption
//! context semantics, a recording of every request, prefix-driven faults and a
//! fixed added latency. See `docs/specs/P02-mocks-and-test-harness/`.

pub mod app;
pub mod config;
pub mod encryption;
pub mod error;
pub mod faults;
pub mod filter;
pub mod meta;
pub mod query;
pub mod record;
pub mod routes;
pub mod spec;
pub mod store;
pub mod time;
pub mod write;

pub use app::{Mock, ResetConnection};
pub use config::Config;
pub mod server;
