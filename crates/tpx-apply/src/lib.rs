//! Applies captured mutations to turbopuffer (ADR 0033). Each record is
//! resolved again through the proxy's `Resolver` contract, which names the
//! physical namespace, the API key and the KMS key and context, and is sent
//! with the bytes the proxy would have sent.
//!
//! The pure parts shared with the replayer live here too, and `tpx-replay`
//! re-exports them: the body reshape, claim checks, per-namespace lanes,
//! the checkpoint and dedupe window, and backoff. See
//! `docs/specs/P15-apply/`.

pub mod apply;
pub mod body;
pub mod checkpoint;
pub mod claim;
pub mod credentials;
pub mod drive;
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
pub use identity::{APPLY_HEADER, HeaderIdentity, Identity};
pub use outcome::{Failure, Skip, Verdict};
pub use retry::Retry;
pub use transport::{Reply, Request, Transport, TransportError};
