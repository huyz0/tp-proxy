//! How a spawned resolve wakes its stream.

use tokio::sync::oneshot;

use crate::actions::Resume;
use crate::filter::Answer;

/// A miss's way back to its stream. Sending wakes the stream; so does a
/// task dropped before it answered (a runtime shutting down, a panic in the
/// resolve), which then reads no answer and replies 503 rather than waiting
/// for Envoy's idle timeout. A stream already gone is never woken.
pub(crate) struct Reply {
    pub(crate) tx: Option<oneshot::Sender<Answer>>,
    pub(crate) resume: Option<Box<dyn Resume>>,
}

impl Reply {
    pub(crate) fn send(mut self, answer: Answer) {
        if let Some(tx) = self.tx.take()
            && tx.send(answer).is_ok()
            && let Some(r) = self.resume.take()
        {
            r.resume();
        }
    }
}

impl Drop for Reply {
    fn drop(&mut self) {
        if let (Some(tx), Some(r)) = (self.tx.take(), self.resume.take())
            && !tx.is_closed()
        {
            r.resume();
        }
    }
}
