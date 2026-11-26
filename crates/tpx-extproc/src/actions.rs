//! `EnvoyActions` over ext_proc messages.
//!
//! The module's glue calls Envoy as the brain asks. Here nothing can be
//! called: Envoy waits for a `ProcessingResponse`. So [`ExtProcActions`]
//! keeps the state Envoy would (the request headers as received, the
//! current body chunk, what earlier chunks Envoy holds, the response) and
//! records each change, and [`crate::Stream`] turns the record into the
//! response for the message being answered.

use std::sync::Arc;

use tokio::sync::Notify;
use tpx_filter::{BodyPart, CaptureStream, EnvoyActions, Metric, RequestHeaders, Resume, Strip};
use tpx_route::LocalReply;

use crate::capture::Captures;
use crate::metrics::Metrics;

/// The request header the credential leaves in. Envoy's `set_filter_state`
/// filter copies it into the `tpx.credential` filter state and a
/// `header_mutation` filter removes it before the router, so the mirror
/// and the access log never see it (ADR 0026, ADR 0018).
pub const CREDENTIAL_HEADER: &str = "x-tpx-credential";

/// One header change: `Some(value)` sets (replaces), `None` removes.
pub(crate) type Op = (Box<str>, Option<Vec<u8>>);

/// Record `op` for `name`, replacing an earlier change to the same name:
/// Envoy applies removals before sets, so only the last change may go out.
fn record(ops: &mut Vec<Op>, name: &str, value: Option<&[u8]>) {
    ops.retain(|(n, _)| &**n != name);
    ops.push((name.into(), value.map(<[u8]>::to_vec)));
}

/// What the brain asked for since the last response, and the state Envoy
/// holds for this stream.
///
/// `Debug` prints names and sizes, never header values or bodies.
pub struct ExtProcActions {
    request: RequestHeaders,
    pub(crate) request_ops: Vec<Op>,
    pub(crate) credential: Option<Vec<u8>>,
    pub(crate) clear_route_cache: bool,
    pub(crate) reply: Option<LocalReply>,
    pub(crate) continued: bool,
    /// The current request body chunk.
    pub(crate) received: Part,
    /// What earlier chunks Envoy holds unanswered.
    pub(crate) buffered: Part,
    /// The response headers, as received and then as changed.
    response: Vec<(Box<str>, Vec<u8>)>,
    pub(crate) response_ops: Vec<Op>,
    /// Every response header the brain set on this stream, for a reply
    /// built in the body phase.
    pub(crate) response_sets: Vec<Op>,
    pub(crate) response_body: Vec<u8>,
    /// The response body as replaced, once the brain took it.
    pub(crate) response_out: Option<Vec<u8>>,
    /// The brain let a held response go on (a capture's acknowledgement).
    pub(crate) encoding_continued: bool,
    /// Capture streams to the bridge, when the config captures.
    pub(crate) captures: Option<Captures>,
    wake: Arc<Notify>,
    metrics: Arc<Metrics>,
}

impl std::fmt::Debug for ExtProcActions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExtProcActions")
            .field("request", &self.request)
            .field(
                "request_ops",
                &self.request_ops.iter().map(|(n, _)| n).collect::<Vec<_>>(),
            )
            .field("credential", &self.credential.is_some())
            .field("reply", &self.reply.map(|r| r.status))
            .field("received", &self.received.bytes.len())
            .field("buffered", &self.buffered.bytes.len())
            .finish_non_exhaustive()
    }
}

/// One request body part and whether the brain replaced it.
#[derive(Debug, Default)]
pub(crate) struct Part {
    pub(crate) bytes: Vec<u8>,
    pub(crate) changed: bool,
}

struct NotifyResume(Arc<Notify>);

impl Resume for NotifyResume {
    fn resume(self: Box<Self>) {
        // Stores a permit when the stream's task is not waiting yet, so a
        // resolve that finishes first is not lost.
        self.0.notify_one();
    }
}

impl ExtProcActions {
    /// Empty state for one stream, waking `wake` when a resolve finishes.
    #[must_use]
    pub fn new(wake: Arc<Notify>, metrics: Arc<Metrics>) -> Self {
        Self {
            request: RequestHeaders::default(),
            request_ops: Vec::new(),
            credential: None,
            clear_route_cache: false,
            reply: None,
            continued: false,
            received: Part::default(),
            buffered: Part::default(),
            response: Vec::new(),
            response_ops: Vec::new(),
            response_sets: Vec::new(),
            response_body: Vec::new(),
            response_out: None,
            encoding_continued: false,
            captures: None,
            wake,
            metrics,
        }
    }

    /// The request headers Envoy sent.
    pub(crate) fn load_request(&mut self, headers: RequestHeaders) {
        self.request = headers;
    }

    /// The first value of a request header as Envoy sent it.
    pub(crate) fn original(&self, name: &str) -> Option<&[u8]> {
        self.request.get(name)
    }

    /// How many values of `name` Envoy sent.
    pub(crate) fn original_count(&self, name: &str) -> usize {
        self.request
            .iter()
            .filter(|(n, _)| *n == name.as_bytes())
            .count()
    }

    /// The response headers Envoy sent.
    pub(crate) fn load_response(&mut self, headers: Vec<(Box<str>, Vec<u8>)>) {
        self.response = headers;
    }
}

/// Capture streams on the service's own connection to the bridge
/// (ADR 0037); with no `--bridge`, none opens.
impl CaptureStream for ExtProcActions {
    fn capture_start(&mut self, _: &str, headers: &[(&str, &[u8])]) -> Option<u64> {
        self.captures.as_mut()?.start(headers)
    }

    fn capture_body(&mut self, stream: u64, part: BodyPart, strip: &mut Strip) -> u64 {
        let Some(c) = self.captures.as_mut() else {
            return 0;
        };
        let bytes = match part {
            BodyPart::Received => &self.received.bytes,
            BodyPart::Buffered => &self.buffered.bytes,
        };
        let mut sent = 0;
        for piece in strip.keep(bytes) {
            if !piece.is_empty() {
                c.data(stream, piece);
                sent += piece.len() as u64;
            }
        }
        sent
    }

    fn capture_trailers(&mut self, stream: u64, status: u16) {
        if let Some(c) = self.captures.as_mut() {
            c.trailers(stream, status);
        }
    }

    fn capture_reset(&mut self, stream: u64) {
        if let Some(c) = self.captures.as_mut() {
            c.reset(stream);
        }
    }
}

impl EnvoyActions for ExtProcActions {
    /// The headers as they will be forwarded, as Envoy's own view is in
    /// the module: what Envoy sent, with the brain's changes so far. A
    /// capture stream copies the routed request's headers (ADR 0037).
    fn request_headers(&self) -> RequestHeaders {
        if self.request_ops.is_empty() {
            return self.request.clone();
        }
        let changed = |n: &[u8]| self.request_ops.iter().any(|(o, _)| o.as_bytes() == n);
        let mut out = RequestHeaders::default();
        for (n, v) in self.request.iter().filter(|(n, _)| !changed(n)) {
            out.push(n, v);
        }
        for (n, v) in &self.request_ops {
            if let Some(v) = v {
                out.push(n.as_bytes(), v);
            }
        }
        out
    }

    fn set_request_header(&mut self, name: &str, value: &[u8]) {
        record(&mut self.request_ops, name, Some(value));
    }

    fn remove_request_header(&mut self, name: &str) {
        record(&mut self.request_ops, name, None);
    }

    fn set_filter_state(&mut self, key: &str, value: &[u8]) {
        // ext_proc cannot set filter state; the one key the brain sets
        // leaves as a header Envoy turns back into it (ADR 0026).
        if key == tpx_filter::CREDENTIAL_STATE {
            self.credential = Some(value.to_vec());
        }
    }

    fn clear_route_cache(&mut self) {
        self.clear_route_cache = true;
    }

    fn send_local_reply(&mut self, reply: LocalReply) {
        self.reply = Some(reply);
    }

    fn continue_decoding(&mut self) {
        self.continued = true;
    }

    /// Only a capture holds a response.
    fn continue_encoding(&mut self) {
        self.encoding_continued = true;
    }

    fn resumer(&mut self) -> Box<dyn Resume> {
        Box::new(NotifyResume(Arc::clone(&self.wake)))
    }

    fn response_status(&self) -> Option<u16> {
        let v = self.response_header(":status")?;
        std::str::from_utf8(&v).ok()?.parse().ok()
    }

    fn response_header(&self, name: &str) -> Option<Vec<u8>> {
        self.response
            .iter()
            .find(|(n, _)| &**n == name)
            .map(|(_, v)| v.clone())
    }

    fn set_response_header(&mut self, name: &str, value: &[u8]) {
        self.response.retain(|(n, _)| &**n != name);
        self.response.push((name.into(), value.to_vec()));
        record(&mut self.response_ops, name, Some(value));
        record(&mut self.response_sets, name, Some(value));
    }

    fn remove_response_header(&mut self, name: &str) {
        self.response.retain(|(n, _)| &**n != name);
        record(&mut self.response_ops, name, None);
        self.response_sets.retain(|(n, _)| &**n != name);
    }

    fn take_response_body(&mut self) -> Vec<u8> {
        self.response_out.get_or_insert_with(Vec::new);
        std::mem::take(&mut self.response_body)
    }

    fn append_response_body(&mut self, body: &[u8]) {
        self.response_out
            .get_or_insert_with(Vec::new)
            .extend_from_slice(body);
    }

    fn metric(&mut self, metric: Metric) {
        self.metrics.record(metric);
    }

    fn with_request_body(&mut self, part: BodyPart, f: &mut dyn FnMut(&[&[u8]])) {
        let bytes = match part {
            BodyPart::Received => &self.received.bytes,
            BodyPart::Buffered => &self.buffered.bytes,
        };
        if bytes.is_empty() {
            f(&[]);
        } else {
            f(&[bytes.as_slice()]);
        }
    }

    fn replace_request_body(&mut self, part: BodyPart, body: &[u8]) {
        let p = match part {
            BodyPart::Received => &mut self.received,
            BodyPart::Buffered => &mut self.buffered,
        };
        p.bytes.clear();
        p.bytes.extend_from_slice(body);
        p.changed = true;
    }
}

#[cfg(test)]
#[path = "actions_tests.rs"]
mod tests;
