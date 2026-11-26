//! [`NullActions`]: Envoy actions that only hand out the request headers.
//! The cost of a `Filter` call against it is the filter's own, with no fake
//! bookkeeping, so the instruction bench and the allocation test measure
//! the brain's share of a hit. Not counted: Envoy's header map work, and the
//! glue's per-stream `Box<TpxFilter>` and header views in
//! `tpx-module-sdk`'s `Actions::request_headers`.

use tpx_route::LocalReply;

use crate::actions::{BodyPart, CaptureStream, EnvoyActions, Metric, Resume};
use crate::{RequestHeaders, Strip};

/// One request header, name and value.
type Pair = (Box<[u8]>, Box<[u8]>);

/// Request headers in, nothing kept but what a measurement asserts on.
#[derive(Debug, Default)]
pub struct NullActions {
    request: Vec<Pair>,
    /// The status of the local reply, if one was sent.
    pub replied: Option<u16>,
    /// How many request headers were set or removed.
    pub edits: usize,
    /// The request body event Envoy received, handed out as one slice.
    pub body: Vec<u8>,
    /// The length of the last body that replaced the received event.
    pub replaced: Option<usize>,
}

impl NullActions {
    /// Actions for a request with these headers, pseudo-headers included.
    #[must_use]
    pub fn new(headers: &[(&str, &str)]) -> Self {
        Self {
            request: headers
                .iter()
                .map(|(n, v)| (n.as_bytes().into(), v.as_bytes().into()))
                .collect(),
            replied: None,
            edits: 0,
            body: Vec::new(),
            replaced: None,
        }
    }

    /// The same actions with `body` as the received body event.
    #[must_use]
    pub fn with_body(mut self, body: &[u8]) -> Self {
        self.body = body.to_vec();
        self
    }
}

struct NoResume;

impl Resume for NoResume {
    fn resume(self: Box<Self>) {}
}

/// No capture streams: a measured route is never captured.
impl CaptureStream for NullActions {
    fn capture_start(&mut self, _: &str, _: &[(&str, &[u8])]) -> Option<u64> {
        None
    }
    fn capture_body(&mut self, _: u64, _: BodyPart, _: &mut Strip) -> u64 {
        0
    }
    fn capture_trailers(&mut self, _: u64, _: u16) {}
    fn capture_reset(&mut self, _: u64) {}
}

impl EnvoyActions for NullActions {
    fn request_headers(&self) -> RequestHeaders {
        RequestHeaders::from_pairs(self.request.iter().map(|(n, v)| (&n[..], &v[..])))
    }
    fn set_request_header(&mut self, _: &str, _: &[u8]) {
        self.edits += 1;
    }
    fn remove_request_header(&mut self, _: &str) {
        self.edits += 1;
    }
    fn set_filter_state(&mut self, _: &str, _: &[u8]) {}
    fn clear_route_cache(&mut self) {}
    fn send_local_reply(&mut self, reply: LocalReply) {
        self.replied = Some(reply.status);
    }
    fn continue_decoding(&mut self) {}
    fn continue_encoding(&mut self) {}
    fn resumer(&mut self) -> Box<dyn Resume> {
        Box::new(NoResume)
    }
    fn response_status(&self) -> Option<u16> {
        None
    }
    fn response_header(&self, _: &str) -> Option<Vec<u8>> {
        None
    }
    fn set_response_header(&mut self, _: &str, _: &[u8]) {}
    fn remove_response_header(&mut self, _: &str) {}
    fn take_response_body(&mut self) -> Vec<u8> {
        Vec::new()
    }
    fn append_response_body(&mut self, _: &[u8]) {}
    fn metric(&mut self, _: Metric) {}
    fn with_request_body(&mut self, part: BodyPart, f: &mut dyn FnMut(&[&[u8]])) {
        match part {
            BodyPart::Received if !self.body.is_empty() => f(&[&self.body]),
            _ => f(&[]),
        }
    }
    fn replace_request_body(&mut self, part: BodyPart, body: &[u8]) {
        if part == BodyPart::Received {
            self.replaced = Some(body.len());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::actions::HeadersStatus;
    use crate::filter::tests::{rig, send};

    #[tokio::test]
    async fn a_hit_through_null_actions_edits_headers_and_never_replies() {
        let rig = rig();
        let head = [
            (":method", "POST"),
            (":path", "/v2/namespaces/orders/query"),
            ("x-tenant", "acme"),
        ];
        // Warm the cache the way the fake would, then hit it.
        drop(
            send(
                &rig,
                &mut crate::fake::FakeActions::request("POST", head[1].1, &head[2..]),
            )
            .await,
        );
        let mut a = NullActions::new(&head);
        let mut f = rig.brain.filter();
        assert_eq!(f.on_request_headers(&mut a, false), HeadersStatus::Continue);
        assert_eq!(a.replied, None);
        assert!(a.edits > 0);
        assert_eq!(a.request_headers().get("x-tenant"), Some(&b"acme"[..]));
        // Every other call is inert.
        a.set_filter_state("k", b"v");
        a.clear_route_cache();
        a.continue_decoding();
        a.continue_encoding();
        a.resumer().resume();
        assert_eq!(a.capture_start("b", &[]), None);
        assert_eq!(a.capture_body(1, BodyPart::Received, &mut Strip::new(0)), 0);
        a.capture_trailers(1, 200);
        a.capture_reset(1);
        assert_eq!((a.response_status(), a.response_header("x")), (None, None));
        a.set_response_header("x", b"y");
        a.remove_response_header("x");
        assert!(a.take_response_body().is_empty());
        a.append_response_body(b"z");
        a.metric(Metric::ResolverLatency(std::time::Duration::ZERO));
        let mut nope = NullActions::new(&[(":method", "GET"), (":path", "/nope")]);
        rig.brain.filter().on_request_headers(&mut nope, false);
        assert_eq!(nope.replied, Some(404));
    }

    #[test]
    fn the_received_body_is_one_slice_and_a_replacement_is_counted() {
        let mut a = NullActions::new(&[]).with_body(b"{}");
        let mut seen = Vec::new();
        a.with_request_body(BodyPart::Received, &mut |s| seen.push(s.concat()));
        a.with_request_body(BodyPart::Buffered, &mut |s| seen.push(s.concat()));
        assert_eq!(seen, [b"{}".to_vec(), Vec::new()]);
        a.replace_request_body(BodyPart::Buffered, b"abc");
        assert_eq!(a.replaced, None);
        a.replace_request_body(BodyPart::Received, b"abc");
        assert_eq!(a.replaced, Some(3));
        let mut empty = NullActions::new(&[]);
        empty.with_request_body(BodyPart::Received, &mut |s| assert!(s.is_empty()));
    }
}
