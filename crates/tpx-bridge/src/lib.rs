//! The capture bridge (ADR 0011): Envoy mirrors each mutating request here
//! and sends its access log here; the bridge joins the two by request id and
//! publishes each successful write to Kafka exactly as it was forwarded.
//!
//! - [`join`]: the sans-I/O join of mirrors and outcomes.
//! - [`spool`]: joined records on disk until Kafka acknowledges them.
//!
//! Every piece that keeps time takes a [`tpx_core::Clock`].

pub mod join;
pub mod spool;
