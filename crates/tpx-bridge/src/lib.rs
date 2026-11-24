//! The capture bridge (ADR 0011): Envoy mirrors each mutating request here
//! and sends its access log here; the bridge joins the two by request id and
//! publishes each successful write to Kafka exactly as it was forwarded.
//!
//! - [`join`]: the sans-I/O join of mirrors and outcomes.
//! - [`record`]: a join decision becomes a capture record.
//! - [`claim`]: bodies over the inline cap go to object storage.
//! - [`spool`]: joined records on disk until Kafka acknowledges them.
//! - [`kafka`]: the `rdkafka` producer.
//! - [`mirror`] and [`als`]: the receivers; [`pipeline`] and [`server`]:
//!   the tasks and listeners; [`config`] and [`metrics`].
//!
//! Every piece that keeps time takes a [`tpx_core::Clock`].

pub mod als;
pub mod claim;
pub mod config;
pub mod join;
pub mod kafka;
pub mod metrics;
pub mod mirror;
pub mod pipeline;
pub mod record;
pub mod server;
pub mod spool;
