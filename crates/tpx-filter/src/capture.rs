//! Capture on a stream to the bridge (ADR 0031). A captured request is
//! held at its headers until the bridge takes its stream, its body goes to
//! the bridge as it goes upstream, and a 2xx answer waits for the bridge's
//! acknowledgement that the record is spooled.
//!
//! ```text
//! Queued (budget) -> Backoff <-> Admitting -> Admitted -> stream ends
//!            \__________ deadline passed: 503 capture_unavailable
//!                                               Admitted, bridge silent
//!                                               for ack_timeout -> reset:
//!                                               a held 2xx goes on lost,
//!                                               a held body gets 503
//! ```
//!
//! Until admitted, the request's headers are stopped and its body is held
//! unscanned under flow control. Once admitted, the held body is scanned
//! and sent on, and each later body event goes to the bridge as it goes
//! upstream. The client's body is held, unscanned, while more than the
//! window is sent and unread, and goes on when the bridge reports a read.

use std::time::Duration;

use tpx_core::{ErrorCode, Resolver, Timestamp};
use tpx_route::local_reply;

use crate::actions::{BodyPart, CaptureEvent, CaptureMetric, EnvoyActions, Metric};
use crate::body::Step;
use crate::budget::{Admit, Home, Place};
use crate::capture_headers::{content_length, copied};
use crate::filter::{Filter, State};
use crate::{Ack, HeadersStatus, RequestHeaders, Strip};

/// Marks a capture stream for the bridge.
pub const CAPTURE_HEADER: &str = "x-tpx-capture";

/// The first retry's delay; each doubles, up to [`MAX_BACKOFF`].
const FIRST_BACKOFF: Duration = Duration::from_millis(20);
/// The longest delay between retries.
const MAX_BACKOFF: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    /// Waiting for room in the worker's budget.
    Queued,
    /// No stream: the last was refused, and a retry is due at `retry_at`.
    Backoff,
    /// A stream is open and the bridge has not answered its headers.
    Admitting,
    /// The bridge took it.
    Admitted,
}

/// One captured request's dealings with the bridge.
pub(crate) struct Capture {
    pub(crate) phase: Phase,
    home: Home,
    place: Place,
    limit: u64,
    headers: Vec<(&'static str, Vec<u8>)>,
    pub(crate) stream: Option<u64>,
    deadline: Timestamp,
    retry_at: Timestamp,
    backoff: Duration,
    sent: u64,
    read: u64,
    /// Drops the inserted member from what the bridge is sent.
    strip: Strip,
    /// The client's body is held for the window.
    body_held: bool,
    /// The upstream's 2xx waits for the acknowledgement.
    pub(crate) response_held: bool,
    /// The upstream answered with this status, sent as the trailers:
    /// nothing more may be sent.
    pub(crate) status: Option<u16>,
    /// When the bridge was last heard from, or the filter began to wait
    /// on it: a wait past this plus the ack timeout gives up.
    pub(crate) heard: Timestamp,
    /// When the pending quiet-bridge wake fires, if one is pending: a
    /// window held and released chunk by chunk adds no timer of its own.
    pub(crate) quiet_at: Option<Timestamp>,
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.home.release(self.limit, self.place);
    }
}

impl<R: Resolver + 'static> Filter<R> {
    /// Start capturing a routed request whose headers are now as they will
    /// be forwarded; `original` is what the client sent. The headers stay
    /// stopped until the bridge takes the stream.
    pub(crate) fn begin_capture(
        &mut self,
        a: &mut impl EnvoyActions,
        original: &RequestHeaders,
    ) -> HeadersStatus {
        let Some(settings) = self.brain.settings.capture.as_ref() else {
            return HeadersStatus::Continue;
        };
        let now = self.brain.clock_now();
        let length = if self.ended {
            Some(0)
        } else {
            content_length(original)
        };
        let limit = settings.max_unacked_bytes;
        // At most a window: no more of the body is ever sent and unread.
        let window = settings.stream_window_bytes;
        let charged = length.map_or(window, |l| l.min(window));
        let home = self.brain.budget.clone();
        let admit = home.with(|b| b.admit(limit, charged, a.resumer()));
        let (place, phase) = match admit {
            Admit::Now(p) => (p, Phase::Backoff),
            Admit::Queued(p) => {
                a.metric(Metric::Capture(CaptureMetric::Queued));
                (p, Phase::Queued)
            }
        };
        self.capture = Some(Box::new(Capture {
            phase,
            home,
            place,
            limit,
            headers: copied(a, &settings.cluster),
            stream: None,
            deadline: now.saturating_add(settings.admit_timeout),
            retry_at: now,
            backoff: FIRST_BACKOFF,
            sent: 0,
            read: 0,
            strip: Strip::new(self.body.as_ref().map_or(0, |b| b.inserted)),
            body_held: false,
            response_held: false,
            status: None,
            heard: now,
            quiet_at: None,
        }));
        self.brain.wake_after(settings.admit_timeout, a.resumer());
        if phase == Phase::Backoff {
            self.open_capture(a);
        }
        HeadersStatus::Stop
    }

    pub(crate) fn capture_mut(&mut self) -> Option<&mut Capture> {
        match self.state {
            State::Routed(_) => self.capture.as_deref_mut(),
            _ => None,
        }
    }

    /// Open the stream, or schedule a retry.
    fn open_capture(&mut self, a: &mut impl EnvoyActions) {
        let Some(cluster) = self
            .brain
            .settings
            .capture
            .as_ref()
            .map(|c| c.cluster.clone())
        else {
            return;
        };
        let Some(cap) = self.capture_mut() else {
            return;
        };
        let headers: Vec<(&str, &[u8])> = cap.headers.iter().map(|(n, v)| (*n, &v[..])).collect();
        match a.capture_start(&cluster, &headers) {
            Some(s) => {
                cap.stream = Some(s);
                cap.phase = Phase::Admitting;
            }
            None => self.capture_refused(a),
        }
    }

    /// The bridge refused the stream or it failed before admission: retry
    /// after a backoff, or answer 503 once the deadline has passed.
    fn capture_refused(&mut self, a: &mut impl EnvoyActions) {
        let now = self.brain.clock_now();
        let Some(cap) = self.capture_mut() else {
            return;
        };
        cap.stream = None;
        if now >= cap.deadline {
            self.capture_unavailable(a);
            return;
        }
        let delay = cap.backoff;
        cap.backoff = (cap.backoff * 2).min(MAX_BACKOFF);
        cap.retry_at = now.saturating_add(delay);
        cap.phase = Phase::Backoff;
        a.metric(Metric::Capture(CaptureMetric::Retried));
        self.brain.wake_after(delay, a.resumer());
    }

    /// Answer 503 `capture_unavailable`: turbopuffer has seen nothing. The
    /// reply is the last call (see `Filter::reply`).
    fn capture_unavailable(&mut self, a: &mut impl EnvoyActions) {
        self.drop_capture(a);
        self.state = State::Done;
        self.body = None;
        a.metric(Metric::Capture(CaptureMetric::Unavailable));
        a.send_local_reply(local_reply(ErrorCode::CaptureUnavailable));
    }

    /// Abandon the capture, resetting its stream: the request is answered
    /// locally, or the stream is ending.
    pub(crate) fn drop_capture(&mut self, a: &mut impl EnvoyActions) {
        if let Some(s) = self.capture.take().and_then(|c| c.stream) {
            a.capture_reset(s);
        }
    }

    /// A wake while capturing: a budget admission, a retry or the deadline.
    /// Any other wake finds nothing due and does nothing.
    pub(crate) fn capture_wake(&mut self, a: &mut impl EnvoyActions) {
        let now = self.brain.clock_now();
        let Some(cap) = self.capture_mut() else {
            return;
        };
        if cap.phase == Phase::Admitted {
            self.quiet_wake(a);
            return;
        }
        if now >= cap.deadline {
            self.capture_unavailable(a);
            return;
        }
        let due = match cap.phase {
            Phase::Queued => cap.home.with(|b| b.is_admitted(cap.place)),
            Phase::Backoff => now >= cap.retry_at,
            Phase::Admitting | Phase::Admitted => false,
        };
        if due {
            self.open_capture(a);
        }
    }

    /// An event on a capture stream. Events for a stream given up are
    /// ignored.
    pub fn on_capture(&mut self, a: &mut impl EnvoyActions, stream: u64, event: CaptureEvent) {
        let window = self
            .brain
            .settings
            .capture
            .as_ref()
            .map_or(0, |c| c.stream_window_bytes);
        let now = self.brain.clock_now();
        let Some(cap) = self.capture_mut() else {
            return;
        };
        if cap.stream != Some(stream) {
            return;
        }
        match event {
            CaptureEvent::Headers(200) if cap.phase == Phase::Admitting => {
                cap.phase = Phase::Admitted;
                cap.heard = now;
                a.metric(Metric::Capture(CaptureMetric::Admitted));
                self.release_held(a);
            }
            CaptureEvent::Headers(_) if cap.phase == Phase::Admitting => {
                a.capture_reset(stream);
                self.capture_refused(a);
            }
            CaptureEvent::Headers(_) => {}
            CaptureEvent::Read(n) => {
                cap.read = cap.read.max(n);
                cap.heard = now;
                if cap.body_held && cap.sent.saturating_sub(cap.read) <= window {
                    cap.body_held = false;
                    self.release_held(a);
                }
            }
            CaptureEvent::Done { ack } => self.capture_ended(a, ack),
            CaptureEvent::Reset => self.capture_ended(a, None),
        }
    }

    /// The stream ended, with `ack` if the bridge sent one.
    pub(crate) fn capture_ended(&mut self, a: &mut impl EnvoyActions, ack: Option<Ack>) {
        let ended = self.ended;
        let Some(cap) = self.capture_mut() else {
            return;
        };
        cap.stream = None;
        match cap.phase {
            Phase::Admitting => {
                self.capture_refused(a);
                return;
            }
            Phase::Queued | Phase::Backoff => return,
            Phase::Admitted => {}
        }
        // The charge goes now, not when the response does.
        cap.home.release(cap.limit, cap.place);
        if cap.response_held {
            cap.response_held = false;
            if ack != Some(Ack::Spooled) {
                a.metric(Metric::Capture(CaptureMetric::Lost));
            }
            a.continue_encoding();
            return;
        }
        if cap.status.is_none() && (!ended || cap.body_held) {
            // Part of the body has not gone upstream: give it up there, so
            // turbopuffer applies nothing uncaptured.
            self.capture_unavailable(a);
        }
        // Otherwise the body is upstream, or held on a source resolve, which
        // `pass_held` refuses: a 2xx yet to come is lost.
    }

    /// Whether the client's body must be held now: before admission, or
    /// over the window.
    pub(crate) fn capture_holds_body(&mut self, a: &mut impl EnvoyActions) -> bool {
        let window = self
            .brain
            .settings
            .capture
            .as_ref()
            .map_or(0, |c| c.stream_window_bytes);
        let Some(cap) = self.capture_mut() else {
            return false;
        };
        match cap.phase {
            Phase::Admitted if cap.stream.is_some() => {
                if !cap.body_held && cap.sent.saturating_sub(cap.read) > window {
                    cap.body_held = true;
                    self.wait_on_bridge(a);
                }
                self.capture.as_ref().is_some_and(|c| c.body_held)
            }
            Phase::Admitted => false,
            _ => true,
        }
    }

    /// Whether the client's trailers must be held: the body before them is.
    pub(crate) fn capture_holds_trailers(&mut self) -> bool {
        self.capture_mut()
            .is_some_and(|c| c.phase != Phase::Admitted || c.body_held)
    }

    /// Send body `part` to the bridge, as it goes upstream.
    pub(crate) fn capture_send(&mut self, a: &mut impl EnvoyActions, part: BodyPart) {
        let Some(cap) = self.capture_mut() else {
            return;
        };
        let (Phase::Admitted, Some(s), None) = (cap.phase, cap.stream, cap.status) else {
            return;
        };
        cap.sent += a.capture_body(s, part, &mut cap.strip);
    }

    /// Scan the held body and let it go on, to the bridge and upstream.
    fn release_held(&mut self, a: &mut impl EnvoyActions) {
        if matches!(self.advance(a, BodyPart::Buffered), Step::Continue) {
            self.pass_held(a);
        }
    }

    /// Let the held, scanned body go on: to the bridge, then upstream. The
    /// continue is the last call. If the stream ended while the body was
    /// held (on a source resolve, say), none of it may go upstream
    /// uncaptured: 503 instead.
    pub(crate) fn pass_held(&mut self, a: &mut impl EnvoyActions) {
        let gone = self.capture_mut().is_some_and(|c| {
            c.phase == Phase::Admitted && c.stream.is_none() && c.status.is_none()
        });
        if gone {
            self.capture_unavailable(a);
            return;
        }
        self.capture_send(a, BodyPart::Buffered);
        a.continue_decoding();
    }

    /// The stream is ending: abandon an open capture stream.
    pub fn on_stream_complete(&mut self, a: &mut impl EnvoyActions) {
        self.drop_capture(a);
    }
}

#[path = "capture_quiet.rs"]
mod quiet;

#[cfg(test)]
#[path = "capture_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "capture_flow_tests.rs"]
mod flow_tests;
