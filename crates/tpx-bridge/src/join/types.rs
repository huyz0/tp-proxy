//! The join's inputs, outputs and bounds.

use std::time::Duration;

use bytes::Bytes;
use tpx_core::capture::{ClaimCheck, DeadLetterReason};
use tpx_core::{LogicalNamespace, PhysicalNamespace, Region, Route, TenantId};

use super::MirrorId;

/// What the mirror's headers say about the write.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MirrorHead {
    /// `x-request-id`.
    pub request_id: String,
    /// `x-tpx-tenant`.
    pub tenant: TenantId,
    /// `x-tpx-logical-ns`.
    pub logical: LogicalNamespace,
    /// `x-tpx-physical-ns`.
    pub physical: PhysicalNamespace,
    /// `x-tpx-cluster`.
    pub region: Region,
    /// `x-tpx-route`, a captured route.
    pub route: Route,
    /// The HTTP method.
    pub method: String,
    /// `content-type`, if any.
    pub content_type: Option<String>,
}

/// The upstream's answer to a write, from its capture stream's trailers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    /// The stream it belongs to (P16, M4 of the review: not matched by
    /// request id, which two streams may share).
    pub id: MirrorId,
    /// The response status; 0 when there was none (a reset).
    pub status: u16,
}

impl Outcome {
    /// Whether the write was applied.
    #[must_use]
    pub fn succeeded(&self) -> bool {
        (200..300).contains(&self.status)
    }
}

/// Why a mirror was not published or dead-lettered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DropReason {
    /// The outcome was not 2xx.
    Status,
    /// The mirror's body broke off before its end.
    MirrorIncomplete,
    /// The pending table was full (count or bytes).
    Overflow,
    /// The mirror's body was over the bridge's body limit.
    BodyTooLarge,
    /// The claim-check store failed while the body streamed into it.
    ClaimFailed,
}

impl DropReason {
    /// The metric label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Status => "status",
            Self::MirrorIncomplete => "mirror_incomplete",
            Self::Overflow => "overflow",
            Self::BodyTooLarge => "body_too_large",
            Self::ClaimFailed => "claim_failed",
        }
    }
}

/// A mirror's body as the bridge holds it: in memory when it is at most
/// the inline cap, else already written to the claim-check store while it
/// streamed in, so that no large body is held whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Payload {
    /// The whole body.
    Inline(Bytes),
    /// A body streamed to the claim-check store.
    Stored(ClaimCheck),
}

impl Payload {
    /// The bytes this holds in memory.
    #[must_use]
    pub fn held(&self) -> usize {
        match self {
            Self::Inline(b) => b.len(),
            Self::Stored(_) => 0,
        }
    }
}

impl From<Bytes> for Payload {
    fn from(b: Bytes) -> Self {
        Self::Inline(b)
    }
}

impl Default for Payload {
    fn default() -> Self {
        Self::Inline(Bytes::new())
    }
}

/// What the join decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Emit {
    /// A successful write: build its record for the main topic.
    Publish {
        /// The stream, whose ack waits for this record.
        id: MirrorId,
        /// The mirror's headers.
        head: MirrorHead,
        /// The 2xx status.
        status: u16,
        /// The body as forwarded.
        body: Payload,
    },
    /// A mirror that cannot be published: build a dead letter.
    DeadLetter {
        /// The stream, whose ack waits for this record.
        id: MirrorId,
        /// The mirror's headers.
        head: MirrorHead,
        /// Why.
        reason: DeadLetterReason,
        /// The body as forwarded.
        body: Payload,
    },
    /// Nothing is published; counted.
    Dropped {
        /// The stream, when it had a place in the table: a stream that
        /// waits for its ack is answered `failed` at once.
        id: Option<MirrorId>,
        /// The route, when known.
        route: Route,
        /// Why.
        reason: DropReason,
    },
    /// A body already in the claim-check store that will have no record:
    /// delete it.
    Discard {
        /// The stored body.
        claim: ClaimCheck,
    },
    /// A 2xx outcome whose mirror never arrived.
    Gap {
        /// The outcome's route, if it carried one.
        route: Option<Route>,
    },
}

/// The join's bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// How long a complete mirror waits for its outcome, and an outcome for
    /// its mirror.
    pub timeout: Duration,
    /// Pending mirrors, and separately orphan outcomes, at most.
    pub max_pending: usize,
    /// Body bytes held by pending mirrors, at most.
    pub max_pending_bytes: usize,
}
