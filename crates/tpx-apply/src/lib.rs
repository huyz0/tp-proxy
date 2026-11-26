//! Applies captured mutations to turbopuffer (ADR 0033). Each record is
//! resolved again through the proxy's `Resolver` contract, which names the
//! physical namespace, the API key and the KMS key and context, and is sent
//! with the bytes the proxy would have sent.
//!
//! The pure parts shared with the replayer live here too, and `tpx-replay`
//! re-exports them: the body reshape, claim checks, per-namespace lanes,
//! the checkpoint and dedupe window, and backoff. See
//! `docs/specs/P15-apply/`.

pub mod body;
pub mod checkpoint;
pub mod claim;
pub mod lanes;
pub mod retry;
