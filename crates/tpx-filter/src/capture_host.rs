//! What a backend that answers Envoy's messages, rather than calling
//! Envoy, reads of a capture (ext_proc, ADR 0037): it must ask for the
//! phases a capture needs up front, hold the response headers message
//! while the brain holds the response, and tell Envoy how long it may
//! hold a message.

use std::time::Duration;

use tpx_core::Resolver;

use crate::filter::Filter;

impl<R: Resolver + 'static> Filter<R> {
    /// Whether this request is captured to the bridge: its body and its
    /// response status must reach the brain.
    #[must_use]
    pub fn capturing(&self) -> bool {
        self.capture.is_some()
    }

    /// Whether the brain holds the response for the bridge's
    /// acknowledgement: `continue_encoding` lets it go.
    pub fn holds_response(&mut self) -> bool {
        self.capture_holds_response()
    }

    /// The longest the brain may hold one message of a captured request:
    /// for admission, or for a silent bridge once admitted. `None` when
    /// nothing is captured.
    #[must_use]
    pub fn capture_hold_limit(&self) -> Option<Duration> {
        let c = self.brain.settings.capture.as_ref()?;
        Some(c.admit_timeout.max(c.ack_timeout))
    }
}
