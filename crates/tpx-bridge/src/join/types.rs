//! The join's inputs, outputs and bounds.

use std::time::Duration;

use bytes::Bytes;
use tpx_core::capture::DeadLetterReason;
use tpx_core::{LogicalNamespace, PhysicalNamespace, Region, Route, TenantId};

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

/// One access log entry, reduced to what the join needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    /// The entry's request id.
    pub request_id: String,
    /// The response status; 0 when Envoy logged none (a reset).
    pub status: u16,
    /// `x-tpx-route`, when the entry carried one.
    pub route: Option<Route>,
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
        }
    }
}

/// What the join decided.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Emit {
    /// A successful write: build its record for the main topic.
    Publish {
        /// The mirror's headers.
        head: MirrorHead,
        /// The 2xx status.
        status: u16,
        /// The body as forwarded.
        body: Bytes,
    },
    /// A mirror that cannot be published: build a dead letter.
    DeadLetter {
        /// The mirror's headers.
        head: MirrorHead,
        /// Why.
        reason: DeadLetterReason,
        /// The body as forwarded.
        body: Bytes,
    },
    /// Nothing is published; counted.
    Dropped {
        /// The route, when known.
        route: Route,
        /// Why.
        reason: DropReason,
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
