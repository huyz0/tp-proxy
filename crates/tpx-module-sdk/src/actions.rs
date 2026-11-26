//! `EnvoyActions` over the SDK's per-stream filter handle.

use envoy_proxy_dynamic_modules_rust_sdk::abi;
use envoy_proxy_dynamic_modules_rust_sdk::{EnvoyHttpFilter, EnvoyHttpFilterScheduler};
use tpx_filter::{BodyPart, CaptureStream, EnvoyActions, Metric, RequestHeaders, Resume, Strip};
use tpx_route::LocalReply;

use crate::metrics::Metrics;

/// The scheduler event a finished resolve commits.
pub(crate) const EVENT_RESOLVED: u64 = 1;

/// One callback's view of the stream.
pub struct Actions<'a, EHF: EnvoyHttpFilter> {
    pub(crate) envoy: &'a mut EHF,
    pub(crate) metrics: &'a Metrics,
}

impl<EHF: EnvoyHttpFilter> std::fmt::Debug for Actions<'_, EHF> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Actions").finish_non_exhaustive()
    }
}

struct SchedulerResume<S>(S);

impl<S: EnvoyHttpFilterScheduler + 'static> Resume for SchedulerResume<S> {
    fn resume(self: Box<Self>) {
        // Delivered only if the stream is still alive (ADR 0016).
        self.0.commit(EVENT_RESOLVED);
    }
}

fn concat(
    chunks: Option<Vec<envoy_proxy_dynamic_modules_rust_sdk::EnvoyMutBuffer<'_>>>,
    into: &mut Vec<u8>,
) {
    for c in chunks.unwrap_or_default() {
        into.extend_from_slice(c.as_slice());
    }
}

/// How long a capture stream may live. The bridge ends it once the record
/// is spooled or given up; this only bounds a bridge that never answers.
const CAPTURE_STREAM_TIMEOUT_MS: u64 = 3_600_000;

impl<EHF: EnvoyHttpFilter> CaptureStream for Actions<'_, EHF> {
    fn capture_start(&mut self, cluster: &str, headers: &[(&str, &[u8])]) -> Option<u64> {
        // Never ended here: the outcome trailers end it (P13.2).
        crate::stream::start(|| {
            let (res, stream) = self.envoy.start_http_stream(
                cluster,
                headers.to_vec(),
                None,
                false,
                CAPTURE_STREAM_TIMEOUT_MS,
            );
            (res == abi::envoy_dynamic_module_type_http_callout_init_result::Success)
                .then_some(stream)
        })
    }

    fn capture_body(&mut self, stream: u64, part: BodyPart, strip: &mut Strip) -> u64 {
        let buffers = match part {
            BodyPart::Received => self.envoy.get_received_request_body(),
            BodyPart::Buffered => self.envoy.get_buffered_request_body(),
        }
        .unwrap_or_default();
        let chunks: Vec<Vec<u8>> = buffers.iter().map(|b| b.as_slice().to_vec()).collect();
        drop(buffers);
        let mut sent = 0;
        for mut c in chunks {
            for piece in strip.keep(&c) {
                if !piece.is_empty() {
                    crate::stream::data(self.envoy, stream, piece);
                    sent += piece.len() as u64;
                }
            }
            // The copy may hold the tenant's key name: zero it before it
            // is freed, as the filter does its own buffers.
            c.fill(0);
            std::hint::black_box(&c);
        }
        sent
    }

    fn capture_trailers(&mut self, stream: u64, status: u16) {
        crate::stream::trailers(self.envoy, stream, status.to_string().as_bytes());
    }

    fn capture_reset(&mut self, stream: u64) {
        crate::stream::reset(self.envoy, stream);
    }
}

impl<EHF: EnvoyHttpFilter> EnvoyActions for Actions<'_, EHF> {
    fn request_headers(&self) -> RequestHeaders {
        let headers = self.envoy.get_request_headers();
        RequestHeaders::from_pairs(headers.iter().map(|(n, v)| (n.as_slice(), v.as_slice())))
    }

    fn set_request_header(&mut self, name: &str, value: &[u8]) {
        self.envoy.set_request_header(name, value);
    }

    fn remove_request_header(&mut self, name: &str) {
        self.envoy.remove_request_header(name);
    }

    fn set_filter_state(&mut self, key: &str, value: &[u8]) {
        self.envoy.set_filter_state_bytes(key.as_bytes(), value);
    }

    fn clear_route_cache(&mut self) {
        self.envoy.clear_route_cache();
    }

    fn send_local_reply(&mut self, reply: LocalReply) {
        let mut headers = vec![("content-type", reply.content_type.as_bytes())];
        if let Some(r) = reply.retry_after {
            headers.push(("retry-after", r.as_bytes()));
        }
        self.envoy.send_response(
            u32::from(reply.status),
            headers,
            Some(reply.body.as_bytes()),
            Some("tpx_local_reply"),
        );
    }

    fn continue_decoding(&mut self) {
        self.envoy.continue_decoding();
    }

    fn continue_encoding(&mut self) {
        self.envoy.continue_encoding();
    }

    fn resumer(&mut self) -> Box<dyn Resume> {
        Box::new(SchedulerResume(self.envoy.new_scheduler()))
    }

    fn response_status(&self) -> Option<u16> {
        let v = self.envoy.get_response_header_value(":status")?;
        std::str::from_utf8(v.as_slice()).ok()?.parse().ok()
    }

    fn response_header(&self, name: &str) -> Option<Vec<u8>> {
        self.envoy
            .get_response_header_value(name)
            .map(|v| v.as_slice().to_vec())
    }

    fn set_response_header(&mut self, name: &str, value: &[u8]) {
        self.envoy.set_response_header(name, value);
    }

    fn remove_response_header(&mut self, name: &str) {
        self.envoy.remove_response_header(name);
    }

    fn take_response_body(&mut self) -> Vec<u8> {
        let buffered = self.envoy.get_buffered_response_body_size();
        let received = self.envoy.get_received_response_body_size();
        let mut body = Vec::with_capacity(buffered + received);
        concat(self.envoy.get_buffered_response_body(), &mut body);
        concat(self.envoy.get_received_response_body(), &mut body);
        self.envoy.drain_buffered_response_body(buffered);
        self.envoy.drain_received_response_body(received);
        body
    }

    fn append_response_body(&mut self, body: &[u8]) {
        // Envoy appends the current chunk to what it buffered when the
        // filter continues, so the mapped body goes in as the current chunk.
        // In the trailer callback there is no current chunk, and the body
        // goes in the buffer Envoy sends with the trailers.
        if !self.envoy.append_received_response_body(body) {
            self.envoy.append_buffered_response_body(body);
        }
    }

    fn metric(&mut self, metric: Metric) {
        self.metrics.record(self.envoy, metric);
    }

    fn with_request_body(&mut self, part: BodyPart, f: &mut dyn FnMut(&[&[u8]])) {
        let buffers = match part {
            BodyPart::Received => self.envoy.get_received_request_body(),
            BodyPart::Buffered => self.envoy.get_buffered_request_body(),
        }
        .unwrap_or_default();
        // An event is a few slices: view them from the stack, and allocate
        // only for a long chain.
        const INLINE: usize = 8;
        if buffers.len() <= INLINE {
            let mut inline: [&[u8]; INLINE] = [&[]; INLINE];
            for (slot, b) in inline.iter_mut().zip(&buffers) {
                *slot = b.as_slice();
            }
            f(&inline[..buffers.len()]);
        } else {
            let slices: Vec<&[u8]> = buffers.iter().map(|b| b.as_slice()).collect();
            f(&slices);
        }
    }

    fn replace_request_body(&mut self, part: BodyPart, body: &[u8]) {
        // The SDK drains from the front and appends at the back, so a
        // changed event is replaced whole (ADR 0017).
        match part {
            BodyPart::Received => {
                let n = self.envoy.get_received_request_body_size();
                self.envoy.drain_received_request_body(n);
                self.envoy.append_received_request_body(body);
            }
            BodyPart::Buffered => {
                let n = self.envoy.get_buffered_request_body_size();
                self.envoy.drain_buffered_request_body(n);
                self.envoy.append_buffered_request_body(body);
            }
        }
    }
}
