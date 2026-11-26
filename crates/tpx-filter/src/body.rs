//! The request body of a scanned route (`Write`, `AsyncCopy`). Each body
//! event goes through the `tpx-json` scanner and on to Envoy: nothing is
//! buffered, and only an event the scanner changes is copied (ADR 0010,
//! 0017). A violation ends the request with a local reply.
//!
//! A copy or branch source that misses the cache suspends the scan: the
//! event is rebuilt as the output so far followed by the unscanned rest,
//! Envoy holds it and what follows under flow control (`Watermark`), and
//! the scan finishes in `on_scheduled` once the source is resolved.

use std::cell::RefCell;
use std::sync::Arc;

use tokio::sync::oneshot;
use tpx_core::{ErrorCode, LogicalNamespace, ResolveRequest, Resolver, Timestamp};
use tpx_json::{Rules, ScanBuffers, ScanError, Scanner};

use crate::actions::{BodyPart, BodyStatus, EnvoyActions, HeadersStatus, Metric};
use crate::filter::{Answer, Filter, State};
use crate::pool::{Pool, Reuse};
use crate::sources::Sources;

/// A source resolve in flight.
struct Waiting {
    answer: oneshot::Receiver<Answer>,
    logical: LogicalNamespace,
    started: Timestamp,
}

/// One scanned request body in flight.
pub(crate) struct Body {
    scanner: Scanner<Sources>,
    /// Bytes at the front of Envoy's held body that are scanned output
    /// already, while the scan is suspended.
    scanned: usize,
    waiting: Option<Waiting>,
    /// Length of the member the scanner inserts, 0 for none: what the
    /// capture leg strips again (ADR 0032).
    pub(crate) inserted: usize,
}

/// How a scan of one body part ended.
enum Scanned {
    /// Every byte was scanned.
    Done,
    /// The scan waits on a source.
    Suspended,
}

/// What the caller does next.
pub(crate) enum Step {
    /// Pass the body on.
    Continue,
    /// Hold it: a source resolve is in flight.
    Hold,
    /// A local reply was sent; touch nothing.
    Replied,
}

thread_local! {
    static FREE_SCANS: RefCell<Vec<ScanBuffers>> = const { RefCell::new(Vec::new()) };
    static FREE_REBUILT: RefCell<Vec<Vec<u8>>> = const { RefCell::new(Vec::new()) };
}
/// Scanner buffers, reused per worker (see [`crate::pool`]). A write's
/// buffers hold little unless a chunk was rebuilt, so 16 are kept, of at
/// most 64 KiB each: 1 MiB a thread.
static SCANS: Pool<ScanBuffers> = Pool::bounded(&FREE_SCANS, 16, 64 << 10);
/// Rebuilt body events, under the same bounds.
static REBUILT: Pool<Vec<u8>> = Pool::bounded(&FREE_REBUILT, 16, 64 << 10);

impl Reuse for ScanBuffers {
    fn held_bytes(&self) -> usize {
        self.capacity_bytes()
    }
    /// [`Scanner::recycle`] has emptied and wiped them already.
    fn reset(&mut self) {}
}

impl Drop for Body {
    fn drop(&mut self) {
        SCANS.give(self.scanner.recycle());
    }
}

/// Zero a rebuilt event, which holds the inserted member and the client's
/// rows, and give it back. An event only grows while it is built, so every
/// byte it was given is below its length.
fn give_rebuilt(mut v: Vec<u8>) {
    tpx_json::wipe_grown(&mut v);
    REBUILT.give(v);
}

impl Body {
    /// The scanner for a request: `insert` is the encryption member when
    /// the grant has a key, nothing when it has none (ADR 0008). Its
    /// buffers come from the worker's free list.
    pub(crate) fn new(rules: &Arc<Rules>, insert: Option<&[u8]>, sources: Sources) -> Self {
        let bufs = SCANS.pop().unwrap_or_default();
        Self {
            scanner: Scanner::reusing(Arc::clone(rules), insert, sources, bufs),
            scanned: 0,
            waiting: None,
            inserted: insert.map_or(0, <[u8]>::len),
        }
    }

    fn code(&mut self, e: &ScanError) -> ErrorCode {
        match e {
            // The client's own source credential: the proxy reads every
            // source with the tenant's key.
            ScanError::ForbiddenKey { key } if &**key == "source_api_key" => {
                ErrorCode::SourceNotPermitted
            }
            ScanError::SourceNotPermitted { .. } => self
                .scanner
                .source_map_mut()
                .refusal
                .unwrap_or_else(|| e.code()),
            _ => e.code(),
        }
    }

    /// Feed `part` through the scanner, past the bytes already scanned.
    /// When any output differs from its input, or the scan suspends, the
    /// part is replaced by the output followed by whatever is unscanned;
    /// otherwise Envoy's buffers are left alone.
    fn scan(&mut self, a: &mut impl EnvoyActions, part: BodyPart) -> Result<Scanned, ErrorCode> {
        let skip = std::mem::take(&mut self.scanned);
        let scanner = &mut self.scanner;
        let mut pass = Pass::default();
        a.with_request_body(part, &mut |slices| pass = Pass::run(scanner, slices, skip));
        if let Some(v) = pass.rebuilt.take() {
            a.replace_request_body(part, &v);
            give_rebuilt(v);
        }
        self.scanned = pass.resume_at.unwrap_or(0);
        pass.result.map_err(|e| self.code(&e))
    }
}

/// One pass of the scanner over a body part's slices.
struct Pass {
    result: Result<Scanned, ScanError>,
    /// The part's new contents, when they changed.
    rebuilt: Option<Vec<u8>>,
    /// Where in `rebuilt` the unscanned bytes start, when suspended.
    resume_at: Option<usize>,
}

impl Default for Pass {
    fn default() -> Self {
        Self {
            result: Ok(Scanned::Done),
            rebuilt: None,
            resume_at: None,
        }
    }
}

/// Append the first `n` bytes of `slices` (`head`), or all bytes after them.
fn copy(v: &mut Vec<u8>, slices: &[&[u8]], n: usize, head: bool) {
    let mut left = n;
    for p in slices {
        let k = left.min(p.len());
        v.extend_from_slice(if head { &p[..k] } else { &p[k..] });
        left -= k;
    }
}

impl Pass {
    fn run(scanner: &mut Scanner<Sources>, slices: &[&[u8]], skip: usize) -> Self {
        let mut pass = Self::default();
        let total: usize = slices.iter().map(|s| s.len()).sum();
        if scanner.is_suspended() {
            // The held source goes out first, after the bytes already
            // scanned.
            let mut v = REBUILT.take(total + 256);
            copy(&mut v, slices, skip, true);
            match scanner.feed(&[]) {
                Ok(o) => v.extend_from_slice(o.bytes()),
                Err(e) => return pass.fail(e),
            }
            if scanner.is_suspended() {
                return pass.suspend(v, slices, skip);
            }
            pass.rebuilt = Some(v);
        }
        let mut pos = 0;
        for s in slices {
            let from = skip.saturating_sub(pos).min(s.len());
            pos += s.len();
            let rest = &s[from..];
            if rest.is_empty() {
                continue;
            }
            let o = match scanner.feed(rest) {
                Ok(o) => o,
                Err(e) => return pass.fail(e),
            };
            let v = match &mut pass.rebuilt {
                Some(v) => v,
                None if o.is_unchanged() => continue,
                None => {
                    let mut v = REBUILT.take(total + o.bytes().len());
                    copy(&mut v, slices, pos - s.len() + from, true);
                    pass.rebuilt.insert(v)
                }
            };
            v.extend_from_slice(o.bytes());
            if let Some(n) = o.suspended() {
                let v = pass.rebuilt.take().unwrap_or_default();
                return pass.suspend(v, slices, pos - rest.len() + n);
            }
        }
        pass
    }

    fn fail(mut self, e: ScanError) -> Self {
        self.result = Err(e);
        self
    }

    /// The scan stopped with `v` as the output so far; the bytes of
    /// `slices` after the first `consumed` stay unscanned behind it.
    fn suspend(mut self, mut v: Vec<u8>, slices: &[&[u8]], consumed: usize) -> Self {
        self.resume_at = Some(v.len());
        copy(&mut v, slices, consumed, false);
        self.rebuilt = Some(v);
        self.result = Ok(Scanned::Suspended);
        self
    }
}

impl<R: Resolver + 'static> Filter<R> {
    fn body(&mut self) -> Option<&mut Body> {
        match self.state {
            State::Routed(_) => self.body.as_deref_mut(),
            _ => None,
        }
    }

    /// Whether a scanned body waits on a source resolve.
    pub(crate) fn waits_on_source(&self) -> bool {
        matches!(self.state, State::Routed(_))
            && self.body.as_ref().is_some_and(|b| b.waiting.is_some())
    }

    /// Answer locally from the body or trailer phase. The reply is the last
    /// call (see `Filter::reply`).
    fn refuse(&mut self, a: &mut impl EnvoyActions, code: ErrorCode) -> BodyStatus {
        self.drop_capture(a);
        self.state = State::Done;
        self.body = None;
        a.metric(Metric::BodyRefused(code));
        a.send_local_reply(tpx_route::local_reply(code));
        BodyStatus::Stop
    }

    /// Scan `part`, finish the body if the client has ended it, and start a
    /// source resolve if the scan suspended.
    pub(crate) fn advance(&mut self, a: &mut impl EnvoyActions, part: BodyPart) -> Step {
        let ended = self.ended;
        let Some(body) = self.body() else {
            return Step::Continue;
        };
        let result = match body.scan(a, part) {
            Ok(Scanned::Done) if ended => body.scanner.finish().map_err(|e| body.code(&e)),
            Ok(Scanned::Done) => Ok(()),
            Ok(Scanned::Suspended) => return self.wait_for_source(a),
            Err(code) => Err(code),
        };
        match result {
            Ok(()) => Step::Continue,
            Err(code) => {
                self.refuse(a, code);
                Step::Replied
            }
        }
    }

    /// Resolve the source the scan waits on, off the worker, as a header
    /// miss does.
    fn wait_for_source(&mut self, a: &mut impl EnvoyActions) -> Step {
        let brain = Arc::clone(&self.brain);
        let started = brain.clock_now();
        let Some(body) = self.body() else {
            return Step::Continue;
        };
        let sources = body.scanner.source_map_mut();
        let Some(logical) = sources.wanted.take() else {
            self.refuse(a, ErrorCode::SourceNotPermitted);
            return Step::Replied;
        };
        let req = ResolveRequest {
            headers: sources.headers.to_resolve_headers(),
            logical_namespace: Some(logical.clone()),
            route: sources.route,
            request_id: sources.headers.get_str("x-request-id").map(str::to_owned),
        };
        let (tx, rx) = oneshot::channel();
        body.waiting = Some(Waiting {
            answer: rx,
            logical,
            started,
        });
        brain.spawn_resolve(req, tx, a.resumer());
        Step::Hold
    }

    /// The resume after a source miss: hand the answer to the scan and go
    /// on with the held body.
    pub(crate) fn resume_source(&mut self, a: &mut impl EnvoyActions) {
        let now = self.brain.clock_now();
        let Some(body) = self.body() else { return };
        let Some(mut w) = body.waiting.take() else {
            return;
        };
        let answer = match w.answer.try_recv() {
            // Not this resolve's wake (a capture timer): keep waiting.
            Err(oneshot::error::TryRecvError::Empty) => {
                body.waiting = Some(w);
                return;
            }
            r => r,
        };
        a.metric(Metric::ResolverLatency(now.saturating_since(w.started)));
        a.metric(Metric::ResolverOutcome(crate::actions::resolve_outcome(
            &answer,
        )));
        let answer = answer.ok();
        body.scanner.source_map_mut().answer(w.logical, answer);
        if let Step::Continue = self.advance(a, BodyPart::Buffered) {
            self.pass_held(a);
        }
    }

    /// The request body phase. Held under flow control while resolving;
    /// on a scanned route, scanned and passed on.
    pub fn on_request_body(
        &mut self,
        a: &mut impl EnvoyActions,
        end_of_stream: bool,
    ) -> BodyStatus {
        self.ended |= end_of_stream;
        if self.is_resolving() || self.waits_on_source() || self.capture_holds_body(a) {
            return BodyStatus::Watermark;
        }
        match self.advance(a, BodyPart::Received) {
            Step::Continue => {
                self.capture_send(a, BodyPart::Received);
                BodyStatus::Continue
            }
            Step::Hold => BodyStatus::Watermark,
            Step::Replied => BodyStatus::Stop,
        }
    }

    /// The request trailer phase. Trailers that arrive while resolving are
    /// held too: Envoy would otherwise release the stopped headers with
    /// them, unrewritten and unstripped. On a scanned route they end the
    /// body.
    pub fn on_request_trailers(&mut self, a: &mut impl EnvoyActions) -> HeadersStatus {
        self.ended = true;
        if self.is_resolving() || self.waits_on_source() || self.capture_holds_trailers() {
            return HeadersStatus::Stop;
        }
        let Some(body) = self.body() else {
            return HeadersStatus::Continue;
        };
        match body.scanner.finish().map_err(|e| body.code(&e)) {
            Ok(()) => HeadersStatus::Continue,
            Err(code) => {
                self.refuse(a, code);
                HeadersStatus::Stop
            }
        }
    }
}
