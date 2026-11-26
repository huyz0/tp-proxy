//! One ext_proc stream: one HTTP request's messages through one filter.
//!
//! Envoy sends a message per phase its processing mode asks for and waits
//! for an answer to each, in order. A message the brain can decide at once
//! is answered at once. A header miss is answered when its resolve wakes
//! the stream ([`Stream::on_wake`]); a body chunk the brain holds
//! (`Watermark`, while a copy source resolves) is answered, with every
//! chunk held after it, when the brain continues. Envoy sends no body until
//! the headers are answered, so a header miss holds nothing else.
//!
//! A captured request (ADR 0037) may be held longer than Envoy's message
//! timeout: at its headers until the bridge takes it, at a body chunk
//! while the bridge reads, at its response headers until the bridge
//! acknowledges. Each hold tells Envoy, once, to wait up to the brain's own
//! limit for it, which then answers or gives up first.

use std::time::Duration;

use std::collections::VecDeque;

use tpx_core::Resolver;
use tpx_filter::{BodyStatus, CaptureEvent, EnvoyActions as _, Filter, HeadersStatus};

use crate::actions::{CREDENTIAL_HEADER, ExtProcActions, Op, Part};
use crate::messages::{
    immediate, local_reply, mode_for, mutation, prefers_async, request_headers, response_headers,
};
use crate::pb::{
    BodyMutation, BodyResponse, CommonResponse, HeadersResponse, ProcessingRequest,
    ProcessingResponse, TrailersResponse, body_mutation::Mutation, processing_request::Request,
    processing_response::Response,
};

/// A request message answered later.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Held {
    Headers,
    Body,
    Trailers,
}

/// See the module docs.
#[derive(Debug)]
pub struct Stream<R> {
    filter: Filter<R>,
    a: ExtProcActions,
    decision_header: bool,
    /// Request messages not answered yet, oldest first.
    held: VecDeque<Held>,
    /// The answer to the response headers, while the brain holds them.
    held_response: Option<ProcessingResponse>,
    /// Envoy was told to wait since the last message it sent.
    extended: bool,
    finished: bool,
}

/// The longest Envoy is told to wait for one message; the generated
/// configs set `max_message_timeout` to it.
pub(crate) const MAX_HOLD: Duration = Duration::from_mins(1);

/// How much longer than the brain's own limit Envoy waits, so the brain's
/// answer or give-up always comes first.
const HOLD_MARGIN: Duration = Duration::from_secs(1);

fn respond(r: Response) -> ProcessingResponse {
    ProcessingResponse {
        response: Some(r),
        ..ProcessingResponse::default()
    }
}

fn body_response(mutation: Option<Mutation>) -> ProcessingResponse {
    respond(Response::RequestBody(BodyResponse {
        response: Some(CommonResponse {
            body_mutation: mutation.map(|m| BodyMutation { mutation: Some(m) }),
            ..CommonResponse::default()
        }),
    }))
}

impl<R: Resolver + 'static> Stream<R> {
    /// A stream for `filter`, answering through `a`. `decision_header` is
    /// the filter config's: it asks for every routed response's headers.
    #[must_use]
    pub fn new(filter: Filter<R>, a: ExtProcActions, decision_header: bool) -> Self {
        Self {
            filter,
            a,
            decision_header,
            held: VecDeque::new(),
            held_response: None,
            extended: false,
            finished: false,
        }
    }

    /// Whether a local reply ended the stream: nothing more is answered.
    #[must_use]
    pub fn finished(&self) -> bool {
        self.finished
    }

    /// Handle one message from Envoy, pushing the answers it allows.
    pub fn on_message(&mut self, msg: ProcessingRequest, out: &mut Vec<ProcessingResponse>) {
        if self.finished {
            return;
        }
        // Envoy restarted its timer for this message: a new override.
        self.extended = false;
        match msg.request {
            Some(Request::RequestHeaders(h)) => {
                self.a.load_request(request_headers(h.headers.as_ref()));
                let status = self.filter.on_request_headers(&mut self.a, h.end_of_stream);
                if self.replied(out) {
                    return;
                }
                match status {
                    HeadersStatus::Continue => out.push(self.request_headers_response()),
                    HeadersStatus::Stop => self.held.push_back(Held::Headers),
                }
            }
            Some(Request::RequestBody(b)) => self.request_body(b.body, b.end_of_stream, out),
            Some(Request::RequestTrailers(_)) => self.request_trailers(out),
            Some(Request::ResponseHeaders(h)) => {
                self.a.load_response(response_headers(h.headers.as_ref()));
                self.filter
                    .on_response_headers(&mut self.a, h.end_of_stream);
                let common = CommonResponse {
                    header_mutation: self.response_mutation(),
                    ..CommonResponse::default()
                };
                let answer = respond(Response::ResponseHeaders(HeadersResponse {
                    response: Some(common),
                }));
                if self.filter.holds_response() {
                    self.held_response = Some(answer);
                } else {
                    out.push(answer);
                }
            }
            Some(Request::ResponseBody(b)) => out.push(self.response_body(b.body)),
            Some(Request::ResponseTrailers(_)) => {
                self.filter.on_response_trailers(&mut self.a);
                out.push(respond(Response::ResponseTrailers(
                    TrailersResponse::default(),
                )));
            }
            None => {}
        }
        self.extend(out);
    }

    /// What the bridge said on capture stream `id`: let the brain go on,
    /// and answer what it releases.
    pub fn on_capture(&mut self, id: u64, event: CaptureEvent, out: &mut Vec<ProcessingResponse>) {
        if matches!(event, CaptureEvent::Done { .. } | CaptureEvent::Reset)
            && let Some(c) = self.a.captures.as_mut()
        {
            c.ended(id);
        }
        if self.finished {
            return;
        }
        self.filter.on_capture(&mut self.a, id, event);
        self.released(out);
    }

    /// The request is over: abandon its capture stream, if one is open.
    pub fn complete(&mut self) {
        self.filter.on_stream_complete(&mut self.a);
    }

    /// Tell Envoy to wait for a captured request's held messages as long
    /// as the brain may hold them. Envoy restarts its timer for every
    /// message it sends and takes one override per message, so each
    /// message that arrives during a hold gets one. The brain's admit and
    /// ack deadlines bound the hold itself.
    fn extend(&mut self, out: &mut Vec<ProcessingResponse>) {
        let holding = !self.held.is_empty() || self.held_response.is_some();
        if !holding || self.extended || self.finished || !self.filter.capturing() {
            return;
        }
        let Some(limit) = self.filter.capture_hold_limit() else {
            return;
        };
        let wait = (limit + HOLD_MARGIN).min(MAX_HOLD);
        self.extended = true;
        out.push(ProcessingResponse {
            override_message_timeout: Some(crate::pb::Duration {
                seconds: i64::try_from(wait.as_secs()).unwrap_or(i64::MAX),
                nanos: i32::try_from(wait.subsec_nanos()).unwrap_or(0),
            }),
            ..ProcessingResponse::default()
        });
    }

    /// After a wake or a capture event: answer what the brain let go.
    fn released(&mut self, out: &mut Vec<ProcessingResponse>) {
        if self.replied(out) {
            return;
        }
        if std::mem::take(&mut self.a.continued) {
            self.flush(out);
        }
        if std::mem::take(&mut self.a.encoding_continued)
            && let Some(r) = self.held_response.take()
        {
            out.push(r);
        }
        self.extend(out);
    }

    fn request_body(
        &mut self,
        body: Vec<u8>,
        end_of_stream: bool,
        out: &mut Vec<ProcessingResponse>,
    ) {
        self.a.received = Part {
            bytes: body,
            changed: false,
        };
        let status = self.filter.on_request_body(&mut self.a, end_of_stream);
        if self.replied(out) {
            return;
        }
        match status {
            BodyStatus::Continue => {
                self.flush(out);
                out.push(self.received_response());
            }
            BodyStatus::Buffer | BodyStatus::Watermark | BodyStatus::Stop => self.hold_received(),
        }
    }

    fn request_trailers(&mut self, out: &mut Vec<ProcessingResponse>) {
        let status = self.filter.on_request_trailers(&mut self.a);
        if self.replied(out) {
            return;
        }
        match status {
            HeadersStatus::Continue => {
                self.flush(out);
                out.push(respond(Response::RequestTrailers(
                    TrailersResponse::default(),
                )));
            }
            HeadersStatus::Stop => self.held.push_back(Held::Trailers),
        }
    }

    /// A resolve finished: let the brain go on, and answer what it releases.
    pub fn on_wake(&mut self, out: &mut Vec<ProcessingResponse>) {
        if self.finished {
            return;
        }
        self.filter.on_scheduled(&mut self.a);
        self.released(out);
    }

    /// Answer a local reply as an immediate response, which ends the stream.
    fn replied(&mut self, out: &mut Vec<ProcessingResponse>) -> bool {
        let Some(reply) = self.a.reply.take() else {
            return false;
        };
        out.push(respond(Response::ImmediateResponse(local_reply(&reply))));
        self.finished = true;
        self.held.clear();
        self.held_response = None;
        true
    }

    /// Answer every held message, in order. Held chunks the brain left as
    /// they came go on unchanged; changed ones go out whole in the first
    /// chunk's answer, and the rest are emptied.
    fn flush(&mut self, out: &mut Vec<ProcessingResponse>) {
        let Part { bytes, changed } = std::mem::take(&mut self.a.buffered);
        let mut bytes = Some(bytes);
        while let Some(h) = self.held.pop_front() {
            match h {
                Held::Headers => out.push(self.request_headers_response()),
                Held::Body if !changed => out.push(body_response(None)),
                Held::Body => out.push(body_response(Some(match bytes.take() {
                    Some(b) => Mutation::Body(b),
                    None => Mutation::ClearBody(true),
                }))),
                Held::Trailers => {
                    out.push(respond(Response::RequestTrailers(
                        TrailersResponse::default(),
                    )));
                }
            }
        }
    }

    /// The current chunk is held by Envoy, behind any held before it. A
    /// hold lasts only while a copy source resolves, and Envoy's per-stream
    /// buffer limit bounds what it sends meanwhile; the replacement it
    /// may become must fit in `MAX_MESSAGE`, so that limit stays under it.
    fn hold_received(&mut self) {
        let chunk = std::mem::take(&mut self.a.received);
        let held = &mut self.a.buffered;
        held.changed |= chunk.changed;
        if held.bytes.is_empty() {
            held.bytes = chunk.bytes;
        } else {
            held.bytes.extend_from_slice(&chunk.bytes);
        }
        self.held.push_back(Held::Body);
    }

    /// The answer to the current chunk: unchanged, or replaced.
    fn received_response(&mut self) -> ProcessingResponse {
        let Part { bytes, changed } = std::mem::take(&mut self.a.received);
        body_response(changed.then_some(Mutation::Body(bytes)))
    }

    /// The answer to the request headers: the brain's changes, the
    /// credential, the route cache clear, and the phases the route needs.
    fn request_headers_response(&mut self) -> ProcessingResponse {
        let mut ops = std::mem::take(&mut self.a.request_ops);
        if let Some(key) = self.a.credential.take() {
            // After the brain's own changes: its removal of a client's
            // `x-tpx-*` copy must not remove the key.
            ops.retain(|(n, _)| &**n != CREDENTIAL_HEADER);
            ops.push((CREDENTIAL_HEADER.into(), Some(key)));
        }
        let a = &self.a;
        let header_mutation = mutation(&ops, |n| (a.original_count(n), a.original(n)));
        let common = CommonResponse {
            header_mutation,
            clear_route_cache: std::mem::take(&mut self.a.clear_route_cache),
            ..CommonResponse::default()
        };
        ProcessingResponse {
            response: Some(Response::RequestHeaders(HeadersResponse {
                response: Some(common),
            })),
            mode_override: mode_for(
                self.filter.routed_on(),
                self.decision_header || prefers_async(self.a.original("prefer")),
                self.filter.capturing(),
            ),
            ..ProcessingResponse::default()
        }
    }

    fn response_mutation(&mut self) -> Option<crate::pb::HeaderMutation> {
        let ops: Vec<Op> = std::mem::take(&mut self.a.response_ops);
        // The response map is not kept as sent; a removal of an absent
        // header is harmless, so every change goes out.
        mutation(&ops, |_| (2, None))
    }

    /// The whole response body (the mode buffers it): mapped, passed, or
    /// replaced by the brain's error reply, sent as an immediate response:
    /// the way the ext_proc API documents for overriding `:status`. It
    /// carries the headers the brain set, not the upstream's others.
    fn response_body(&mut self, body: Vec<u8>) -> ProcessingResponse {
        self.a.response_body = body;
        self.a.response_out = None;
        self.filter.on_response_body(&mut self.a, true);
        let out = self.a.response_out.take();
        let status = self
            .a
            .response_ops
            .iter()
            .find(|(n, _)| &**n == ":status")
            .and_then(|(_, v)| std::str::from_utf8(v.as_deref()?).ok()?.parse::<u16>().ok());
        if let Some(status) = status {
            self.finished = true;
            let content_type = self.a.response_header("content-type").unwrap_or_default();
            let content_type = String::from_utf8_lossy(&content_type).into_owned();
            return respond(Response::ImmediateResponse(immediate(
                status,
                &content_type,
                &out.unwrap_or_default(),
                &self.a.response_sets,
            )));
        }
        let common = CommonResponse {
            header_mutation: self.response_mutation(),
            body_mutation: out.map(|b| BodyMutation {
                mutation: Some(Mutation::Body(b)),
            }),
            ..CommonResponse::default()
        };
        respond(Response::ResponseBody(BodyResponse {
            response: Some(common),
        }))
    }
}

#[cfg(test)]
#[path = "stream_tests.rs"]
pub(crate) mod tests;

#[cfg(test)]
#[path = "stream_body_tests.rs"]
mod body_tests;
