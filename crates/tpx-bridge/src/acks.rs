//! Who is waiting for a record to be spooled (ADR 0031).
//!
//! A capture stream answers its client only once the record it carries
//! is in the spool. The stream registers its [`MirrorId`] here before the
//! outcome goes to the join; the builder settles it after the append.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::oneshot;

use crate::join::MirrorId;

/// The answer a capture stream ends with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ack {
    /// The record is in the spool.
    Spooled,
    /// It never will be: the spool refused it, or it went elsewhere.
    Failed,
}

impl Ack {
    /// The `x-tpx-ack` trailer's value.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Spooled => "spooled",
            Self::Failed => "failed",
        }
    }
}

/// The waiting streams, by stream.
#[derive(Debug, Clone, Default)]
pub struct Acks(Arc<Mutex<HashMap<MirrorId, oneshot::Sender<Ack>>>>);

impl Acks {
    /// Wait for stream `id`'s record.
    #[must_use]
    pub fn wait(&self, id: MirrorId) -> oneshot::Receiver<Ack> {
        let (tx, rx) = oneshot::channel();
        self.lock().insert(id, tx);
        rx
    }

    /// Answer stream `id`, if it waits.
    pub fn settle(&self, id: MirrorId, ack: Ack) {
        if let Some(tx) = self.lock().remove(&id) {
            let _ = tx.send(ack);
        }
    }

    /// Stop waiting for stream `id`.
    pub fn forget(&self, id: MirrorId) {
        self.lock().remove(&id);
    }

    /// Streams waiting now.
    #[must_use]
    pub fn waiting(&self) -> usize {
        self.lock().len()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<MirrorId, oneshot::Sender<Ack>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_settled_wait_gets_its_answer_and_others_are_untouched() {
        let acks = Acks::default();
        let id = MirrorId::for_test;
        let a = acks.wait(id(1));
        let b = acks.wait(id(2));
        acks.settle(id(1), Ack::Spooled);
        acks.settle(id(3), Ack::Failed);
        assert_eq!(a.await.unwrap(), Ack::Spooled);
        assert_eq!(acks.waiting(), 1);
        acks.forget(id(2));
        assert!(b.await.is_err(), "forgotten");
        assert_eq!(acks.waiting(), 0);
        assert_eq!(
            (Ack::Spooled.as_str(), Ack::Failed.as_str()),
            ("spooled", "failed")
        );
    }
}
