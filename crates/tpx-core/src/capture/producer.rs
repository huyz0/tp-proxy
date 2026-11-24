//! The bridge's seam to Kafka (ADR 0027). `tpx_bridge::kafka` implements it
//! with `rdkafka`; `tpx_testkit::InMemoryProducer` is the fake.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

use super::CaptureRecord;

/// Which topic a record goes to. The names are the producer's config.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Topic {
    /// Successful mutations, for replay.
    Mutations,
    /// Mirrors that could not be published, with a reason header.
    DeadLetter,
}

/// Why a record was not queued or not acknowledged. Messages come from the
/// client library and never hold a record's value or a credential.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProduceError {
    /// The local queue is full; try again after some acks.
    #[error("the producer queue is full")]
    Full,
    /// The broker or client refused this record for good (too large,
    /// unknown topic).
    #[error("record rejected: {0}")]
    Rejected(String),
    /// Delivery failed in a way a retry may fix (broker down, timeout).
    #[error("delivery failed: {0}")]
    Failed(String),
}

/// The broker's acknowledgement of one queued record.
pub struct Ack(Pin<Box<dyn Future<Output = Result<(), ProduceError>> + Send>>);

impl Ack {
    /// An acknowledgement that resolves with `f`.
    pub fn new(f: impl Future<Output = Result<(), ProduceError>> + Send + 'static) -> Self {
        Self(Box::pin(f))
    }

    /// An acknowledgement that is already decided.
    #[must_use]
    pub fn ready(r: Result<(), ProduceError>) -> Self {
        Self::new(std::future::ready(r))
    }
}

impl fmt::Debug for Ack {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Ack")
    }
}

impl Future for Ack {
    type Output = Result<(), ProduceError>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        self.0.as_mut().poll(cx)
    }
}

/// A Kafka producer as the bridge sees it.
pub trait Producer: Send + Sync {
    /// Queue `record` for `topic` under its key. Records queued in order
    /// with the same key are delivered in that order; the returned [`Ack`]
    /// resolves once the broker has acknowledged the record (`acks=all`).
    ///
    /// # Errors
    ///
    /// The record could not be queued at all.
    fn enqueue(&self, topic: Topic, record: &CaptureRecord) -> Result<Ack, ProduceError>;
}
