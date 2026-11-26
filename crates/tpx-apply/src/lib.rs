//! Applies captured mutations to turbopuffer (ADR 0033). Each record is
//! resolved again through the proxy's `Resolver` contract, which names the
//! physical namespace, the API key and the KMS key and context, and is sent
//! with the bytes the proxy would have sent.
//!
//! The pure parts shared with the replayer live here too, and `tpx-replay`
//! re-exports them: the body reshape, claim checks, per-namespace lanes,
//! the checkpoint and dedupe window, and backoff. See
//! `docs/specs/P15-apply/`, and `docs/guide/apply.md` for operators.
//!
//! ```no_run
//! use std::collections::BTreeMap;
//! use std::sync::Arc;
//! use std::time::Duration;
//!
//! use futures_util::stream;
//! use tpx_apply::claim::UrlClaims;
//! use tpx_apply::{
//!     Applier, CredentialFiles, Done, DriveOptions, Entry, HeaderIdentity, HttpTransport,
//!     Options, Retry, Sink, drive,
//! };
//! use tpx_core::{Region, SystemClock};
//! use tpx_resolver::{GrpcResolver, ResolverConfig};
//!
//! struct Log;
//!
//! impl Sink for Log {
//!     fn done(&mut self, d: &Done) {
//!         println!("{} {} {}", d.request_id, d.target, d.verdict.as_str());
//!     }
//!     fn checkpoint(&mut self, offsets: &BTreeMap<i32, i64>) {
//!         // Commit `offsets` to the consumer group here.
//!         let _ = offsets;
//!     }
//! }
//!
//! # async fn run(entries: Vec<Entry>) -> Result<(), Box<dyn std::error::Error>> {
//! let resolver = GrpcResolver::start(
//!     ResolverConfig::new("/run/tpx/resolver.sock"),
//!     Arc::new(SystemClock::new()),
//! )?;
//! let endpoints = BTreeMap::from([(
//!     Region::parse("gcp-us-central1")?,
//!     "https://gcp-us-central1.turbopuffer.com".to_owned(),
//! )]);
//! let retry = Retry {
//!     initial: Duration::from_millis(100),
//!     max: Duration::from_secs(10),
//!     max_attempts: 8,
//! };
//! let applier = Applier::new(
//!     resolver,
//!     HttpTransport::new()?,
//!     // The resolver sees a service token and the record's tenant.
//!     Arc::new(
//!         HeaderIdentity::new()
//!             .with("authorization", "Bearer <service token>")
//!             .tenant_as("x-tenant"),
//!     ),
//!     Arc::new(CredentialFiles::new(BTreeMap::from([(
//!         "tpuf-prod".to_owned(),
//!         "/etc/tpx/keys/tpuf-prod".into(),
//!     )]))),
//!     Arc::new(UrlClaims),
//!     Options::new(endpoints, retry),
//! );
//! let summary = drive(&applier, stream::iter(entries), DriveOptions::default(), &mut Log).await;
//! println!("applied {} failed {}", summary.applied, summary.failed);
//! # Ok(())
//! # }
//! ```

pub mod apply;
pub mod body;
pub mod checkpoint;
pub mod claim;
pub mod credentials;
pub mod drive;
pub mod http;
pub mod identity;
pub mod lanes;
pub mod outcome;
pub mod retry;
pub mod transport;

#[cfg(test)]
mod testing;

pub use apply::{Applier, CONTEXT_FIELD, Options};
pub use credentials::{CredentialFiles, Credentials};
pub use drive::{Done, DriveOptions, Entry, OnFailure, Sink, Summary, drive};
pub use http::HttpTransport;
pub use identity::{APPLY_HEADER, HeaderIdentity, Identity};
pub use outcome::{Failure, Skip, Verdict};
pub use retry::Retry;
pub use transport::{Reply, Request, Transport, TransportError};
