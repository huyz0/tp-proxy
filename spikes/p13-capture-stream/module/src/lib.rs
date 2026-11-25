//! P13.2 spike: a captured request streamed to the bridge on the SDK's side
//! stream, the request held until the bridge answers its headers, the
//! response held until the bridge acknowledges.
//!
//! Driven by request headers so one build answers every question:
//!
//! - `x-cap: 1`        capture this request (otherwise pass through).
//! - `x-cap-window: N` flow control: hold the client's body while more than
//!                     N bytes are sent and not yet reported read by the
//!                     bridge (its response data frames are 8-byte LE
//!                     totals). Absent: no flow control.
//!
//! Throwaway code, outside the workspace and every check.

use envoy_proxy_dynamic_modules_rust_sdk::*;

declare_init_functions!(init, new_http_filter_config_fn);

fn init() -> bool {
    true
}

fn new_http_filter_config_fn<EC: EnvoyHttpFilterConfig, EHF: EnvoyHttpFilter>(
    _c: &mut EC,
    _name: &str,
    _config: &[u8],
) -> Option<Box<dyn HttpFilterConfig<EHF>>> {
    Some(Box::new(Config))
}

struct Config;

impl<EHF: EnvoyHttpFilter> HttpFilterConfig<EHF> for Config {
    fn new_http_filter(&self, _envoy: &mut EHF) -> Box<dyn HttpFilter<EHF>> {
        Box::new(Probe::default())
    }
}

#[derive(Default, PartialEq, Eq, Clone, Copy, Debug)]
enum Phase {
    #[default]
    Off,
    Admitting,
    Admitted,
    Done,
}

#[derive(Default)]
struct Probe {
    phase: Phase,
    stream: Option<u64>,
    window: Option<u64>,
    sent: u64,
    read: u64,
    body_held: bool,
    req_ended: bool,
    resp_held: bool,
    resp_status: u16,
    acked: bool,
    stream_ended: bool,
    progress: Vec<u8>,
    end_why: Option<String>,
}

type ReqHeaders = abi::envoy_dynamic_module_type_on_http_filter_request_headers_status;
type ReqBody = abi::envoy_dynamic_module_type_on_http_filter_request_body_status;
type RespHeaders = abi::envoy_dynamic_module_type_on_http_filter_response_headers_status;

fn header<EHF: EnvoyHttpFilter>(e: &EHF, name: &str) -> Option<String> {
    e.get_request_header_value(name)
        .map(|v| String::from_utf8_lossy(v.as_slice()).into_owned())
}

impl Probe {
    fn over_window(&self) -> bool {
        self.window
            .is_some_and(|w| self.sent.saturating_sub(self.read) > w)
    }

    fn release_response<EHF: EnvoyHttpFilter>(&mut self, e: &mut EHF, why: &str) {
        if self.resp_held {
            e.set_response_header("x-cap-end", why.as_bytes());
            self.resp_held = false;
            e.continue_encoding();
        }
    }
}

impl<EHF: EnvoyHttpFilter> HttpFilter<EHF> for Probe {
    fn on_request_headers(&mut self, e: &mut EHF, end_of_stream: bool) -> ReqHeaders {
        if header(e, "x-cap").is_none() {
            return ReqHeaders::Continue;
        }
        self.window = header(e, "x-cap-window").and_then(|w| w.parse().ok());
        self.req_ended = end_of_stream;
        let path = header(e, ":path").unwrap_or_else(|| "/".into());
        let (res, handle) = e.start_http_stream(
            "bridge",
            vec![
                (":method", b"POST"),
                (":path", path.as_bytes()),
                (":authority", b"bridge"),
                ("x-tpx-capture", b"1"),
            ],
            None,
            false,
            600_000,
        );
        if res != abi::envoy_dynamic_module_type_http_callout_init_result::Success {
            e.send_response(503, vec![], Some(b"capture_unavailable"), None);
            return ReqHeaders::StopIteration;
        }
        self.stream = Some(handle);
        if header(e, "x-cap-fast").is_some() {
            // Measurement only: forward without waiting for admission.
            self.phase = Phase::Admitted;
            return ReqHeaders::Continue;
        }
        self.phase = Phase::Admitting;
        ReqHeaders::StopIteration
    }

    fn on_request_body(&mut self, e: &mut EHF, end_of_stream: bool) -> ReqBody {
        if self.phase == Phase::Off {
            return ReqBody::Continue;
        }
        self.req_ended |= end_of_stream;
        let mut chunk = Vec::new();
        if let Some(bufs) = e.get_received_request_body() {
            for b in bufs {
                chunk.extend_from_slice(b.as_slice());
            }
        }
        if let Some(h) = self.stream {
            self.sent += chunk.len() as u64;
            // SAFETY: `h` came from start_http_stream and has not ended.
            unsafe {
                // Never end the stream with data: the outcome trailers end it.
                e.send_http_stream_data(h, &chunk, false);
            }
        }
        if self.phase == Phase::Admitting {
            return ReqBody::StopIterationAndWatermark;
        }
        if self.over_window() {
            self.body_held = true;
            return ReqBody::StopIterationAndWatermark;
        }
        ReqBody::Continue
    }

    fn on_response_headers(&mut self, e: &mut EHF, _end: bool) -> RespHeaders {
        if self.phase == Phase::Off {
            return RespHeaders::Continue;
        }
        self.resp_status = e
            .get_response_header_value(":status")
            .and_then(|v| std::str::from_utf8(v.as_slice()).ok()?.parse().ok())
            .unwrap_or(0);
        let status = self.resp_status.to_string();
        if let Some(h) = self.stream {
            // SAFETY: as above.
            unsafe {
                e.send_http_stream_trailers(h, vec![("x-tpx-status", status.as_bytes())]);
            }
        }
        if (200..300).contains(&self.resp_status) && !self.acked && !self.stream_ended {
            self.resp_held = true;
            return RespHeaders::StopIteration;
        }
        let why = self.end_why.clone().unwrap_or_else(|| "notheld".into());
        e.set_response_header("x-cap-end", why.as_bytes());
        RespHeaders::Continue
    }

    fn on_response_body(
        &mut self,
        _e: &mut EHF,
        _end: bool,
    ) -> abi::envoy_dynamic_module_type_on_http_filter_response_body_status {
        // Continue here would release the held headers too.
        if self.resp_held {
            return abi::envoy_dynamic_module_type_on_http_filter_response_body_status::StopIterationAndBuffer;
        }
        abi::envoy_dynamic_module_type_on_http_filter_response_body_status::Continue
    }

    fn on_http_stream_headers(
        &mut self,
        e: &mut EHF,
        _h: u64,
        headers: &[(EnvoyBuffer, EnvoyBuffer)],
        _end: bool,
    ) {
        let ok = headers
            .iter()
            .any(|(k, v)| k.as_slice() == b":status" && v.as_slice() == b"200");
        if self.phase == Phase::Admitting {
            if ok {
                self.phase = Phase::Admitted;
                e.continue_decoding();
            } else {
                self.phase = Phase::Done;
                e.send_response(503, vec![], Some(b"capture_unavailable"), None);
            }
        }
    }

    fn on_http_stream_data(
        &mut self,
        e: &mut EHF,
        _h: u64,
        data: &[EnvoyBuffer],
        _end: bool,
    ) {
        for d in data {
            self.progress.extend_from_slice(d.as_slice());
        }
        while self.progress.len() >= 8 {
            let mut n = [0u8; 8];
            n.copy_from_slice(&self.progress[..8]);
            self.read = u64::from_le_bytes(n);
            self.progress.drain(..8);
        }
        if self.body_held && !self.over_window() {
            self.body_held = false;
            e.continue_decoding();
        }
    }

    fn on_http_stream_trailers(
        &mut self,
        e: &mut EHF,
        _h: u64,
        trailers: &[(EnvoyBuffer, EnvoyBuffer)],
    ) {
        self.acked = trailers
            .iter()
            .any(|(k, v)| k.as_slice() == b"x-tpx-ack" && v.as_slice() == b"spooled");
        self.release_response(e, "ack");
    }

    fn on_http_stream_complete(&mut self, e: &mut EHF, _h: u64) {
        self.stream = None;
        self.stream_ended = true;
        self.end_why.get_or_insert_with(|| "complete".into());
        self.release_response(e, "complete");
    }

    fn on_http_stream_reset(
        &mut self,
        e: &mut EHF,
        _h: u64,
        reason: abi::envoy_dynamic_module_type_http_stream_reset_reason,
    ) {
        let why = format!("reset:{reason:?}:sent{}", self.sent);
        self.end_why = Some(why.clone());
        self.stream = None;
        self.stream_ended = true;
        if self.phase == Phase::Admitting {
            self.phase = Phase::Done;
            e.send_response(503, vec![], Some(b"capture_unavailable"), None);
            return;
        }
        if self.body_held {
            self.body_held = false;
            e.continue_decoding();
        }
        self.release_response(e, &why);
    }

    fn on_stream_complete(&mut self, e: &mut EHF) {
        if let Some(h) = self.stream.take() {
            // SAFETY: as above.
            unsafe { e.reset_http_stream(h) };
        }
    }
}
