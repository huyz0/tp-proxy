//! Who is waiting for a record to be spooled (ADR 0031).
//!
//! A capture stream answers its client only once the record it carries
//! is in the spool. The stream registers its request id here before the
//! outcome goes to the join; the builder settles it after the append.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::oneshot;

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

/// The waiting streams, by request id.
#[derive(Debug, Clone, Default)]
pub struct Acks(Arc<Mutex<HashMap<String, oneshot::Sender<Ack>>>>);

impl Acks {
    /// Wait for `request_id`'s record. A second wait for the same id
    /// replaces the first, whose receiver then sees the sender gone.
    #[must_use]
    pub fn wait(&self, request_id: &str) -> oneshot::Receiver<Ack> {
        let (tx, rx) = oneshot::channel();
        self.lock().insert(request_id.to_owned(), tx);
        rx
    }

    /// Answer whoever waits for `request_id`, if anyone does.
    pub fn settle(&self, request_id: &str, ack: Ack) {
        if let Some(tx) = self.lock().remove(request_id) {
            let _ = tx.send(ack);
        }
    }

    /// Stop waiting for `request_id`.
    pub fn forget(&self, request_id: &str) {
        self.lock().remove(request_id);
    }

    /// Streams waiting now.
    #[must_use]
    pub fn waiting(&self) -> usize {
        self.lock().len()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, oneshot::Sender<Ack>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_settled_wait_gets_its_answer_and_others_are_untouched() {
        let acks = Acks::default();
        let a = acks.wait("a");
        let b = acks.wait("b");
        acks.settle("a", Ack::Spooled);
        acks.settle("nobody", Ack::Failed);
        assert_eq!(a.await.unwrap(), Ack::Spooled);
        assert_eq!(acks.waiting(), 1);
        acks.forget("b");
        assert!(b.await.is_err(), "forgotten");
        assert_eq!(acks.waiting(), 0);
        assert_eq!(
            (Ack::Spooled.as_str(), Ack::Failed.as_str()),
            ("spooled", "failed")
        );
    }
}
