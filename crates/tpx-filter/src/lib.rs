//! The filter brain: a per-request state machine over an `EnvoyActions` trait.
//!
//! Sans-I/O: the brain reads headers through [`EnvoyActions`], hands
//! resolves to a [`Spawn`]er and is woken through a [`Resume`] handle. The
//! module glue (`tpx-module-sdk`) implements those over the Envoy SDK and a
//! Tokio runtime; [`fake`] implements them in memory, and [`null`] as no-ops
//! for measurement. See
//! `docs/specs/P07-filter-and-module-routing/`.

mod actions;
mod body;
mod budget;
mod capture;
mod capture_headers;
mod capture_host;
mod capture_strip;
mod classified;
mod config;
pub mod encryption;
pub mod fake;
mod filter;
mod headers;
pub mod null;
mod pool;
mod response;
mod routing;
mod sources;
mod wake;

pub use actions::{
    Ack, BodyPart, BodyStatus, CacheResult, CaptureEvent, CaptureMetric, CaptureStream,
    EnvoyActions, HeadersStatus, Metric, Outcome, ReadReports, Resume, Spawn, Task, route_label,
};
pub use capture::CAPTURE_HEADER;
pub use capture_strip::Strip;
pub use config::{
    Capture, CaptureConfig, ConfigError, FilterConfig, MIN_STREAM_WINDOW, PassThroughRule, Settings,
};
pub use filter::{
    Brain, CLUSTER_HEADER, CREDENTIAL_STATE, DECISION_HEADER, Filter, LOGICAL_HEADER, OWN_PREFIX,
    PHYSICAL_HEADER, ROUTE_HEADER, TENANT_HEADER,
};
pub use headers::RequestHeaders;
