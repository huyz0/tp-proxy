//! The request body of a scanned route (`Write`, `AsyncCopy`). Each body
//! event goes through the `tpx-json` scanner and on to Envoy: nothing is
//! buffered, and only an event the scanner changes is copied (ADR 0010,
//! 0017). A violation ends the request with a local reply.

use std::sync::Arc;

use tpx_core::{ErrorCode, Grant, Resolver};
use tpx_json::{Rules, Scanner};

use crate::actions::{BodyPart, BodyStatus, EnvoyActions, HeadersStatus, Metric};
use crate::encryption;
use crate::filter::{Filter, State};
use crate::sources::Sources;

/// One scanned request body in flight.
pub(crate) struct Body {
    scanner: Scanner<Sources>,
}

impl Body {
    /// The scanner for a request under `grant`: the encryption member when
    /// the grant has a key, nothing when it has none (ADR 0008).
    pub(crate) fn new(rules: &Arc<Rules>, grant: &Grant, context_field: &str) -> Box<Self> {
        let insert = grant
            .kms
            .as_ref()
            .map(|k| encryption::member(k, context_field));
        Box::new(Self {
            scanner: Scanner::with(Arc::clone(rules), insert, Sources),
        })
    }

    /// Feed every slice of `part` through the scanner. When any output
    /// differs from its slice, the part is replaced by the whole output;
    /// otherwise Envoy's buffers are left alone.
    fn scan(&mut self, a: &mut impl EnvoyActions, part: BodyPart) -> Result<(), ErrorCode> {
        let scanner = &mut self.scanner;
        let mut failed = None;
        let mut rebuilt: Option<Vec<u8>> = None;
        a.with_request_body(part, &mut |slices| {
            for (i, s) in slices.iter().enumerate() {
                let out = match scanner.feed(s) {
                    Ok(out) => out,
                    Err(e) => {
                        failed = Some(e.code());
                        return;
                    }
                };
                if rebuilt.is_none() && !out.is_unchanged() {
                    let total: usize = slices.iter().map(|s| s.len()).sum();
                    let mut v = Vec::with_capacity(total + out.bytes().len());
                    for p in &slices[..i] {
                        v.extend_from_slice(p);
                    }
                    rebuilt = Some(v);
                }
                if let Some(v) = &mut rebuilt {
                    v.extend_from_slice(out.bytes());
                }
            }
        });
        if let Some(code) = failed {
            return Err(code);
        }
        if let Some(v) = rebuilt {
            a.replace_request_body(part, &v);
        }
        Ok(())
    }

    /// The end of the body: it must have been one complete object.
    fn finish(&mut self) -> Result<(), ErrorCode> {
        self.scanner.finish().map_err(|e| e.code())
    }
}

impl<R: Resolver + 'static> Filter<R> {
    fn body(&mut self) -> Option<&mut Body> {
        match &mut self.state {
            State::Routed(r) => r.body.as_deref_mut(),
            _ => None,
        }
    }

    /// Answer locally from the body or trailer phase. The reply is the last
    /// call (see `Filter::reply`).
    fn refuse(&mut self, a: &mut impl EnvoyActions, code: ErrorCode) -> BodyStatus {
        self.state = State::Done;
        a.metric(Metric::BodyRefused(code));
        a.send_local_reply(tpx_route::local_reply(code));
        BodyStatus::Stop
    }

    /// Scan `part`, and finish the body if the client has ended it.
    fn scan_part(&mut self, a: &mut impl EnvoyActions, part: BodyPart) -> Result<(), ErrorCode> {
        let ended = self.ended;
        let Some(body) = self.body() else {
            return Ok(());
        };
        body.scan(a, part)?;
        if ended {
            body.finish()?;
        }
        Ok(())
    }

    /// The request body phase. Held under flow control while resolving;
    /// on a scanned route, scanned and passed on.
    pub fn on_request_body(
        &mut self,
        a: &mut impl EnvoyActions,
        end_of_stream: bool,
    ) -> BodyStatus {
        self.ended |= end_of_stream;
        if self.is_resolving() {
            return BodyStatus::Watermark;
        }
        match self.scan_part(a, BodyPart::Received) {
            Ok(()) => BodyStatus::Continue,
            Err(code) => self.refuse(a, code),
        }
    }

    /// The request trailer phase. Trailers that arrive while resolving are
    /// held too: Envoy would otherwise release the stopped headers with
    /// them, unrewritten and unstripped. On a scanned route they end the
    /// body.
    pub fn on_request_trailers(&mut self, a: &mut impl EnvoyActions) -> HeadersStatus {
        self.ended = true;
        if self.is_resolving() {
            return HeadersStatus::Stop;
        }
        let Some(body) = self.body() else {
            return HeadersStatus::Continue;
        };
        match body.finish() {
            Ok(()) => HeadersStatus::Continue,
            Err(code) => {
                self.refuse(a, code);
                HeadersStatus::Stop
            }
        }
    }

    /// After a resumed miss routed the request: scan what Envoy held during
    /// the pause. Returns whether to continue decoding; on a violation the
    /// local reply has been sent and nothing may follow.
    pub(crate) fn scan_held(&mut self, a: &mut impl EnvoyActions) -> bool {
        match self.scan_part(a, BodyPart::Buffered) {
            Ok(()) => true,
            Err(code) => {
                self.refuse(a, code);
                false
            }
        }
    }
}
