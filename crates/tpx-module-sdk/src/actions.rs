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

/// The most of [`SCRATCH`]'s buffer a worker keeps between callbacks.
const SCRATCH_KEEP_BYTES: usize = 1 << 20;

thread_local! {
    /// The captured chunks of the current callback, and each one's length.
    static SCRATCH: std::cell::RefCell<(Vec<u8>, Vec<usize>)> =
        const { std::cell::RefCell::new((Vec::new(), Vec::new())) };
}

/// Send each chunk of `bytes` (split at `lens`) less what `strip` drops,
/// and return how many bytes were sent. A chunk `strip` cut held the
/// inserted member, which names the tenant's key: it alone is zeroed, as
/// the filter zeroes its own buffers.
fn send_kept(
    bytes: &mut [u8],
    lens: &[usize],
    strip: &mut Strip,
    mut send: impl FnMut(&[u8]),
) -> u64 {
    let (mut at, mut sent) = (0, 0u64);
    for &len in lens {
        let Some(chunk) = bytes.get_mut(at..at + len) else {
            break;
        };
        at += len;
        let mut kept = 0;
        for piece in strip.keep(chunk) {
            if !piece.is_empty() {
                send(piece);
                kept += piece.len();
            }
        }
        sent += kept as u64;
        if kept < len {
            chunk.fill(0);
            std::hint::black_box(&chunk);
        }
    }
    sent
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
        // The chunks are copied out because sending needs the handle the
        // borrowed buffers hold, into one buffer per worker that is reused
        // (L1 of the review: no allocation, no zeroing of every chunk).
        SCRATCH.with(|cell| {
            // Never re-entered today; if it ever is, a fresh buffer rather
            // than a panic inside Envoy.
            let mut fresh = (Vec::new(), Vec::new());
            let mut held = cell.try_borrow_mut();
            let (bytes, lens) = match held.as_deref_mut() {
                Ok(s) => s,
                Err(_) => &mut fresh,
            };
            bytes.clear();
            lens.clear();
            let buffers = match part {
                BodyPart::Received => self.envoy.get_received_request_body(),
                BodyPart::Buffered => self.envoy.get_buffered_request_body(),
            }
            .unwrap_or_default();
            for b in &buffers {
                bytes.extend_from_slice(b.as_slice());
                lens.push(b.as_slice().len());
            }
            drop(buffers);
            let sent = send_kept(bytes, lens, strip, |piece| {
                crate::stream::data(self.envoy, stream, piece);
            });
            // One large callback must not pin its size on the worker.
            if bytes.capacity() > SCRATCH_KEEP_BYTES {
                bytes.clear();
                bytes.shrink_to(SCRATCH_KEEP_BYTES);
            }
            sent
        })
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

#[cfg(test)]
mod tests {
    use super::*;

    /// P18-AC9: every chunk is sent less the stripped member, and only the
    /// chunk that held it is zeroed.
    #[test]
    fn p18_ac9_only_the_chunk_holding_the_member_is_zeroed() {
        let member = br#""encryption":{"k":1},"#;
        let mut bytes = Vec::new();
        bytes.extend_from_slice(b"{");
        bytes.extend_from_slice(member);
        bytes.extend_from_slice(br#""upsert_rows":[]}"#);
        let lens = [1 + member.len(), bytes.len() - 1 - member.len()];
        let mut strip = Strip::new(member.len());
        let mut out = Vec::new();
        let sent = send_kept(&mut bytes, &lens, &mut strip, |p| out.extend_from_slice(p));
        assert_eq!(out, br#"{"upsert_rows":[]}"#);
        assert_eq!(sent, out.len() as u64);
        assert!(
            bytes[..lens[0]].iter().all(|&b| b == 0),
            "the member's chunk"
        );
        assert_eq!(&bytes[lens[0]..], br#""upsert_rows":[]}"#, "left as it was");
    }
}
