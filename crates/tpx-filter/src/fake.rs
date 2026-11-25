//! In-memory fakes for the filter's seams: [`FakeActions`] behaves like one
//! Envoy stream, [`FakeSpawner`] holds spawned tasks until a test runs them.
//! They live beside the traits they fake (docs/standards/testing.md) and are
//! public so benches and other crates' tests can drive a real `Filter`.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tpx_core::Resolver;
use tpx_route::LocalReply;

use crate::actions::{BodyPart, BodyStatus, EnvoyActions, Metric, Resume, Spawn, Task};
use crate::{Filter, RequestHeaders};

/// One stream's worth of Envoy state, mutated the way Envoy would.
///
/// `Debug` prints header names and filter state keys only.
#[derive(Default)]
pub struct FakeActions {
    /// The request header map, in order.
    pub request: Vec<(String, Vec<u8>)>,
    /// Filter state set by the filter.
    pub filter_state: BTreeMap<String, Vec<u8>>,
    /// How often the route cache was cleared.
    pub route_cache_clears: usize,
    /// The local reply, if one was sent.
    pub local_reply: Option<LocalReply>,
    /// How often decoding was continued after a stop.
    pub continued: usize,
    /// How often a resumer fired. Shared with every resumer handed out.
    pub resumed: Arc<AtomicUsize>,
    /// How often the request headers were read.
    pub header_reads: AtomicUsize,
    /// The response header map, `:status` included.
    pub response: Vec<(String, Vec<u8>)>,
    /// The response body buffered so far.
    pub response_body: Vec<u8>,
    /// Every metric event, in order.
    pub metrics: Vec<Metric>,
    /// Request-side calls made after the local reply. Envoy may free the
    /// filter inside `send_local_reply` when it is sent from a resumed
    /// callback, so the reply must be the callback's last call; a test
    /// asserts this stays empty.
    pub after_reply: Vec<&'static str>,
    /// The current body event's slices.
    pub received: Vec<Vec<u8>>,
    /// The request body held by earlier `Buffer` or `Watermark` returns.
    pub buffered: Vec<Vec<u8>>,
    /// The request body Envoy has sent upstream.
    pub forwarded: Vec<u8>,
    /// How often the filter replaced a request body part.
    pub replaced: usize,
    /// How often the response was continued after a stop.
    pub encoding_continued: usize,
    /// The capture streams the filter opened.
    pub capture: FakeCapture,
}

impl FakeActions {
    /// A request with `:method`, `:path` and `headers`.
    #[must_use]
    pub fn request(method: &str, path: &str, headers: &[(&str, &str)]) -> Self {
        let mut a = Self::default();
        a.request
            .push((":method".into(), method.as_bytes().to_vec()));
        a.request.push((":path".into(), path.as_bytes().to_vec()));
        for (n, v) in headers {
            a.request.push(((*n).to_owned(), v.as_bytes().to_vec()));
        }
        a
    }

    /// The first value of a request header as text.
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.request
            .iter()
            .find(|(n, _)| n == name)
            .and_then(|(_, v)| std::str::from_utf8(v).ok())
    }

    /// The first value of a response header as text.
    #[must_use]
    pub fn response_header_str(&self, name: &str) -> Option<&str> {
        self.response
            .iter()
            .find(|(n, _)| n == name)
            .and_then(|(_, v)| std::str::from_utf8(v).ok())
    }

    /// Upstream answers with `status`, `headers` and `body`.
    pub fn respond(&mut self, status: u16, headers: &[(&str, &str)], body: &[u8]) {
        self.response.clear();
        self.response
            .push((":status".into(), status.to_string().into_bytes()));
        for (n, v) in headers {
            self.response.push(((*n).to_owned(), v.as_bytes().to_vec()));
        }
        self.response_body = body.to_vec();
    }

    pub(crate) fn mark(&mut self, call: &'static str) {
        if self.local_reply.is_some() {
            self.after_reply.push(call);
        }
    }

    /// How often a resumer fired.
    #[must_use]
    pub fn resumes(&self) -> usize {
        self.resumed.load(Ordering::SeqCst)
    }

    /// Play one request body event through `f` the way Envoy does: the
    /// event's `slices` are the received body; `Continue` sends what was
    /// held and the event upstream, `Buffer` and `Watermark` hold the event,
    /// `Stop` drops it.
    pub fn body<R: Resolver + 'static>(
        &mut self,
        f: &mut Filter<R>,
        slices: &[&[u8]],
        end_of_stream: bool,
    ) -> BodyStatus {
        self.received = slices.iter().map(|s| s.to_vec()).collect();
        let status = f.on_request_body(self, end_of_stream);
        let received = std::mem::take(&mut self.received);
        match status {
            BodyStatus::Continue => {
                self.release();
                self.forwarded.extend(received.concat());
            }
            BodyStatus::Buffer | BodyStatus::Watermark => self.buffered.extend(received),
            BodyStatus::Stop => {}
        }
        status
    }

    fn release(&mut self) {
        self.forwarded.extend(self.buffered.concat());
        self.buffered.clear();
    }

    pub(crate) fn part(&mut self, part: BodyPart) -> &mut Vec<Vec<u8>> {
        match part {
            BodyPart::Received => &mut self.received,
            BodyPart::Buffered => &mut self.buffered,
        }
    }
}

struct FakeResume(Arc<AtomicUsize>);

impl Resume for FakeResume {
    fn resume(self: Box<Self>) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

impl EnvoyActions for FakeActions {
    fn request_headers(&self) -> RequestHeaders {
        self.header_reads.fetch_add(1, Ordering::SeqCst);
        RequestHeaders::from_pairs(self.request.iter().map(|(n, v)| (n.as_bytes(), &v[..])))
    }

    fn set_request_header(&mut self, name: &str, value: &[u8]) {
        self.mark("set_request_header");
        self.remove_request_header(name);
        self.request.push((name.to_owned(), value.to_vec()));
    }

    fn remove_request_header(&mut self, name: &str) {
        self.mark("remove_request_header");
        self.request.retain(|(n, _)| n != name);
    }

    fn set_filter_state(&mut self, key: &str, value: &[u8]) {
        self.mark("set_filter_state");
        self.filter_state.insert(key.to_owned(), value.to_vec());
    }

    fn clear_route_cache(&mut self) {
        self.mark("clear_route_cache");
        self.route_cache_clears += 1;
    }

    fn send_local_reply(&mut self, reply: LocalReply) {
        self.mark("send_local_reply");
        self.local_reply = Some(reply);
    }

    fn continue_decoding(&mut self) {
        self.mark("continue_decoding");
        self.continued += 1;
        self.release();
    }

    fn continue_encoding(&mut self) {
        self.encoding_continued += 1;
    }

    fn resumer(&mut self) -> Box<dyn Resume> {
        self.mark("resumer");
        Box::new(FakeResume(Arc::clone(&self.resumed)))
    }

    fn response_status(&self) -> Option<u16> {
        self.response_header_str(":status")?.parse().ok()
    }

    fn response_header(&self, name: &str) -> Option<Vec<u8>> {
        self.response
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.clone())
    }

    fn set_response_header(&mut self, name: &str, value: &[u8]) {
        self.remove_response_header(name);
        self.response.push((name.to_owned(), value.to_vec()));
    }

    fn remove_response_header(&mut self, name: &str) {
        self.response.retain(|(n, _)| n != name);
    }

    fn take_response_body(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.response_body)
    }

    fn append_response_body(&mut self, body: &[u8]) {
        self.response_body.extend_from_slice(body);
    }

    fn metric(&mut self, metric: Metric) {
        self.mark("metric");
        self.metrics.push(metric);
    }

    fn with_request_body(&mut self, part: BodyPart, f: &mut dyn FnMut(&[&[u8]])) {
        self.mark("with_request_body");
        let slices: Vec<&[u8]> = self.part(part).iter().map(Vec::as_slice).collect();
        f(&slices);
    }

    fn replace_request_body(&mut self, part: BodyPart, body: &[u8]) {
        self.mark("replace_request_body");
        self.replaced += 1;
        let p = self.part(part);
        p.clear();
        if !body.is_empty() {
            p.push(body.to_vec());
        }
    }
}

impl fmt::Debug for FakeActions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FakeActions")
            .field(
                "request",
                &self.request.iter().map(|(n, _)| n).collect::<Vec<_>>(),
            )
            .field(
                "filter_state",
                &self.filter_state.keys().collect::<Vec<_>>(),
            )
            .field("local_reply", &self.local_reply.map(|r| r.status))
            .field("continued", &self.continued)
            .field("forwarded", &self.forwarded.len())
            .field("after_reply", &self.after_reply)
            .field("capture", &self.capture.started.len())
            .finish_non_exhaustive()
    }
}

/// Holds spawned tasks until [`FakeSpawner::run`] awaits them, so a test
/// decides when a resolve finishes.
#[derive(Default)]
pub struct FakeSpawner {
    tasks: Mutex<Vec<Task>>,
    timers: Mutex<Vec<(Duration, Box<dyn Resume>)>>,
}

impl FakeSpawner {
    /// No tasks yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Tasks spawned and not yet run.
    #[must_use]
    pub fn pending(&self) -> usize {
        self.tasks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    /// Run every task spawned so far to completion, concurrently, and
    /// return how many ran.
    pub async fn run(&self) -> usize {
        let tasks = std::mem::take(&mut *self.tasks.lock().unwrap_or_else(PoisonError::into_inner));
        let n = tasks.len();
        let mut set: Vec<_> = tasks.into_iter().map(Some).collect();
        std::future::poll_fn(|cx| {
            let mut done = true;
            for slot in &mut set {
                if let Some(t) = slot {
                    if t.as_mut().poll(cx).is_ready() {
                        *slot = None;
                    } else {
                        done = false;
                    }
                }
            }
            if done {
                std::task::Poll::Ready(())
            } else {
                std::task::Poll::Pending
            }
        })
        .await;
        n
    }

    /// The delays of the wakes asked for and not yet fired, in order.
    #[must_use]
    pub fn timers(&self) -> Vec<Duration> {
        self.timers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|(d, _)| *d)
            .collect()
    }

    /// Fire every wake asked for so far, whatever its delay, and return
    /// how many fired. The test advances its clock first.
    pub fn fire_timers(&self) -> usize {
        let timers =
            std::mem::take(&mut *self.timers.lock().unwrap_or_else(PoisonError::into_inner));
        let n = timers.len();
        for (_, r) in timers {
            r.resume();
        }
        n
    }

    /// Drop every pending task unrun, as a runtime shutting down would.
    pub fn drop_all(&self) {
        self.tasks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }
}

impl Spawn for FakeSpawner {
    fn spawn(&self, task: Task) {
        self.tasks
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(task);
    }

    fn wake_after(&self, delay: Duration, resume: Box<dyn Resume>) {
        self.timers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((delay, resume));
    }
}

impl fmt::Debug for FakeSpawner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FakeSpawner")
            .field("pending", &self.pending())
            .finish()
    }
}

#[path = "fake_capture.rs"]
mod capture;
pub use capture::{FakeCapture, Headers};

#[cfg(test)]
#[path = "fake_tests.rs"]
mod tests;
