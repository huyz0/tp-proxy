//! Replayer (ADR 0013): consumes the capture topic and re-sends each
//! selected record through a tp-proxy listener under the target's identity,
//! so the proxy applies the target's mapping, credential, key and context.
//! It holds no turbopuffer key.
//!
//! The binary is a thin shell; every decision is here, behind two seams
//! tier 1 tests drive with fakes: the Kafka consumer and the HTTP transport.
//! See `docs/specs/P10-replay/`.

pub mod body;
pub mod claim;
pub mod config;
pub mod http;
pub mod lanes;
pub mod record;
pub mod send;
