//! Envoy dynamic-module glue over the tpx filter brain.
//!
//! Everything here adapts: [`Actions`] implements `tpx_filter::EnvoyActions`
//! over the Envoy v1.37.0 SDK, [`RuntimeSpawner`] runs resolves on a Tokio
//! runtime owned by each filter config, and a scheduler commit brings the
//! answer back to the stream's worker (ADR 0016). Decisions live in
//! `tpx-filter`; this crate holds none, so it is covered by the e2e tiers.
//!
//! `tpx-module` declares the init functions with
//! [`new_http_filter_config`].

mod actions;
mod config;
mod metrics;
mod stream;

pub use actions::Actions;
pub use config::{RuntimeSpawner, new_http_filter_config};
