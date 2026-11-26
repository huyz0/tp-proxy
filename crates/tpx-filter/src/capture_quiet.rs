//! A silent bridge after admission (P16, M5 of the review). Once a write
//! is admitted, the filter waits on the bridge in two places: for a read
//! report while the client's body is held for the window, and for the
//! acknowledgement while the upstream's 2xx is held. A bridge that stops
//! answering without closing its connection (stopped, partitioned, its
//! disk hung) would hold both for as long as the stream lives, an hour.
//! Past `ack_timeout` without a word, the capture is given up as if its
//! stream had been reset: a held 2xx goes on and counts `capture_lost`; a
//! body not all upstream yet is given up there with 503.

use std::time::Duration;

use tpx_core::Resolver;

use crate::actions::EnvoyActions;
use crate::filter::Filter;

/// How early a wake may fire and still count as the quiet-bridge one, so
/// a timer that rounds down never ends its chain.
const SLACK: Duration = Duration::from_millis(1);

impl<R: Resolver + 'static> Filter<R> {
    /// The filter begins to wait on the bridge: start the clock on it. One
    /// wake is pending at a time: one already set fires no later than this
    /// wait's deadline, and sets the next.
    pub(crate) fn wait_on_bridge(&mut self, a: &mut impl EnvoyActions) {
        let Some(timeout) = self.brain.settings.capture.as_ref().map(|c| c.ack_timeout) else {
            return;
        };
        let now = self.brain.clock_now();
        let Some(cap) = self.capture_mut() else {
            return;
        };
        cap.heard = now;
        if cap.quiet_at.is_some() {
            return;
        }
        cap.quiet_at = Some(now.saturating_add(timeout));
        self.brain.wake_after(timeout, a.resumer());
    }

    /// A wake on an admitted capture: give up on a bridge silent for the
    /// ack timeout while the filter waits on it, else wake again when it
    /// would be.
    pub(crate) fn quiet_wake(&mut self, a: &mut impl EnvoyActions) {
        let Some(timeout) = self.brain.settings.capture.as_ref().map(|c| c.ack_timeout) else {
            return;
        };
        let now = self.brain.clock_now();
        let Some(cap) = self.capture_mut() else {
            return;
        };
        match cap.quiet_at {
            // Another wake (the admission timer's): the quiet one is still
            // to come.
            Some(at) if now.saturating_add(SLACK) < at => return,
            Some(_) => cap.quiet_at = None,
            None => {}
        }
        let Some(stream) = cap.stream else {
            return;
        };
        if !(cap.body_held || cap.response_held) {
            return;
        }
        let due = cap.heard.saturating_add(timeout);
        if now < due {
            cap.quiet_at = Some(due);
            self.brain
                .wake_after(due.saturating_since(now), a.resumer());
            return;
        }
        a.capture_reset(stream);
        self.capture_ended(a, None);
    }
}

#[cfg(test)]
#[path = "capture_quiet_tests.rs"]
mod tests;
