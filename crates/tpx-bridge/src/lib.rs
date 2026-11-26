//! The capture bridge (ADRs 0011, 0031): the filter streams each captured
//! write here with the upstream's status in its trailers; the bridge joins
//! the body to that outcome, spools the record, acknowledges the stream,
//! and publishes each successful write to Kafka exactly as it was
//! forwarded.
//!
//! - [`join`]: the sans-I/O join of mirrors and outcomes.
//! - [`record`]: a join decision becomes a capture record.
//! - [`claim`]: bodies over the inline cap go to object storage.
//! - [`spool`]: joined records on disk until Kafka acknowledges them.
//! - [`kafka`]: the `rdkafka` producer.
//! - [`capture`]: capture streams, which the filter holds its client on
//!   until [`acks`] says the record is spooled (ADR 0031).
//! - [`mirror`]: the receiver; [`pipeline`] and [`server`]:
//!   the tasks and listeners; [`config`], [`metrics`] and [`health`].
//!
//! Every piece that keeps time takes a [`tpx_core::Clock`].

pub mod acks;
pub mod capture;
pub mod claim;
pub mod config;
pub mod health;
pub mod join;
pub mod kafka;
pub mod metrics;
pub mod mirror;
pub mod pipeline;
pub mod record;
pub mod room;
pub mod server;
pub mod spool;
