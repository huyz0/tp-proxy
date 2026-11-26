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

/// ext_proc does not capture: its config refuses a `capture` block, so the
/// filter never opens a stream here.
impl CaptureStream for ExtProcActions {
    fn capture_start(&mut self, _: &str, _: &[(&str, &[u8])]) -> Option<u64> {
        None
    }
    fn capture_body(&mut self, _: u64, _: BodyPart, _: &mut Strip) -> u64 {
        0
    }
    fn capture_trailers(&mut self, _: u64, _: u16) {}
    fn capture_reset(&mut self, _: u64) {}
}

impl EnvoyActions for ExtProcActions {
    fn request_headers(&self) -> RequestHeaders {
        self.request.clone()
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

    /// Only a capture holds a response, and ext_proc does not capture.
    fn continue_encoding(&mut self) {}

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
mod tests {
    use super::*;

    fn actions() -> ExtProcActions {
        ExtProcActions::new(Arc::new(Notify::new()), Arc::new(Metrics::default()))
    }

    #[test]
    fn only_the_last_change_to_a_header_goes_out() {
        let mut a = actions();
        a.set_request_header("x-a", b"1");
        a.remove_request_header("x-a");
        a.set_request_header("x-b", b"2");
        a.set_request_header("x-b", b"3");
        let ops: Vec<_> = a
            .request_ops
            .iter()
            .map(|(n, v)| (&**n, v.clone()))
            .collect();
        assert_eq!(ops, [("x-a", None), ("x-b", Some(b"3".to_vec()))]);
    }

    #[test]
    fn only_the_credential_state_is_kept() {
        let mut a = actions();
        a.set_filter_state("other", b"x");
        assert!(a.credential.is_none());
        a.set_filter_state(tpx_filter::CREDENTIAL_STATE, b"key");
        assert_eq!(a.credential.as_deref(), Some(&b"key"[..]));
    }

    #[test]
    fn the_response_view_follows_changes_and_reads_the_status() {
        let mut a = actions();
        a.load_response(vec![
            (":status".into(), b"200".to_vec()),
            ("content-length".into(), b"5".to_vec()),
        ]);
        assert_eq!(a.response_status(), Some(200));
        a.remove_response_header("content-length");
        assert_eq!(a.response_header("content-length"), None);
        a.set_response_header("x-d", b"v");
        assert_eq!(a.response_header("x-d"), Some(b"v".to_vec()));
        a.set_response_header(":status", b"nope");
        assert_eq!(a.response_status(), None);
        a.remove_response_header("x-d");
        assert!(a.response_sets.iter().all(|(n, _)| &**n != "x-d"));
    }

    #[test]
    fn a_taken_body_is_replaced_even_when_nothing_is_appended() {
        let mut a = actions();
        a.response_body = b"abc".to_vec();
        assert_eq!(a.take_response_body(), b"abc");
        assert_eq!(a.response_out.as_deref(), Some(&b""[..]));
        a.append_response_body(b"x");
        a.append_response_body(b"y");
        assert_eq!(a.response_out.as_deref(), Some(&b"xy"[..]));
    }

    #[test]
    fn body_parts_are_viewed_and_replaced_separately() {
        let mut a = actions();
        let mut seen = Vec::new();
        a.with_request_body(BodyPart::Received, &mut |s| seen.push(s.len()));
        a.received.bytes = b"r".to_vec();
        a.buffered.bytes = b"bb".to_vec();
        a.with_request_body(BodyPart::Received, &mut |s| seen.push(s.concat().len()));
        a.with_request_body(BodyPart::Buffered, &mut |s| seen.push(s.concat().len()));
        assert_eq!(seen, [0, 1, 2]);
        a.replace_request_body(BodyPart::Buffered, b"new");
        assert!(a.buffered.changed && !a.received.changed);
        assert_eq!(a.buffered.bytes, b"new");
        a.replace_request_body(BodyPart::Received, b"");
        assert!(a.received.changed && a.received.bytes.is_empty());
    }

    #[test]
    fn debug_names_no_values() {
        let mut a = actions();
        a.load_request(RequestHeaders::from_pairs([(
            &b"x-tenant"[..],
            &b"acme"[..],
        )]));
        a.set_filter_state(tpx_filter::CREDENTIAL_STATE, b"secret-key");
        let d = format!("{a:?}");
        assert!(
            d.contains("x-tenant") && !d.contains("acme") && !d.contains("secret-key"),
            "{d}"
        );
    }

    #[tokio::test]
    async fn a_resume_before_the_wait_is_not_lost() {
        let wake = Arc::new(Notify::new());
        let mut a = ExtProcActions::new(Arc::clone(&wake), Arc::new(Metrics::default()));
        a.resumer().resume();
        tokio::time::timeout(std::time::Duration::from_secs(1), wake.notified())
            .await
            .unwrap();
        a.continue_decoding();
        a.clear_route_cache();
        assert!(a.continued && a.clear_route_cache);
    }
}
