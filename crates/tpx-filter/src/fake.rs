//! In-memory fakes for the filter's seams: [`FakeActions`] behaves like one
//! Envoy stream, [`FakeSpawner`] holds spawned tasks until a test runs them.
//! They live beside the traits they fake (docs/standards/testing.md) and are
//! public so benches and other crates' tests can drive a real `Filter`.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use tpx_route::LocalReply;

use crate::RequestHeaders;
use crate::actions::{EnvoyActions, Metric, Resume, Spawn, Task};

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

    fn mark(&mut self, call: &'static str) {
        if self.local_reply.is_some() {
            self.after_reply.push(call);
        }
    }

    /// How often a resumer fired.
    #[must_use]
    pub fn resumes(&self) -> usize {
        self.resumed.load(Ordering::SeqCst)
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
            .field("after_reply", &self.after_reply)
            .finish_non_exhaustive()
    }
}

/// Holds spawned tasks until [`FakeSpawner::run`] awaits them, so a test
/// decides when a resolve finishes.
#[derive(Default)]
pub struct FakeSpawner {
    tasks: Mutex<Vec<Task>>,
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
}

impl fmt::Debug for FakeSpawner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FakeSpawner")
            .field("pending", &self.pending())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tpx_core::ErrorCode;

    #[test]
    fn header_edits_behave_like_a_header_map() {
        let mut a = FakeActions::request("GET", "/x", &[("x-a", "1")]);
        a.set_request_header("x-a", b"2");
        assert_eq!(a.header("x-a"), Some("2"));
        a.remove_request_header("x-a");
        assert_eq!(a.header("x-a"), None);
        assert_eq!(a.request_headers().get_str(":path"), Some("/x"));
        assert_eq!(a.header_reads.load(Ordering::SeqCst), 1);
        a.set_filter_state("k", b"v");
        a.clear_route_cache();
        a.continue_decoding();
        a.send_local_reply(tpx_route::local_reply(ErrorCode::RouteNotSupported));
        let d = format!("{a:?}");
        assert!(d.contains("404") && !d.contains("\"v\""), "{d}");
    }

    #[test]
    fn responses_and_bodies() {
        let mut a = FakeActions::default();
        assert_eq!(a.response_status(), None);
        a.respond(200, &[("content-type", "application/json")], b"{}");
        assert_eq!(a.response_status(), Some(200));
        assert_eq!(
            a.response_header("content-type"),
            Some(b"application/json".to_vec())
        );
        a.set_response_header("x", b"1");
        assert_eq!(a.response_header_str("x"), Some("1"));
        a.remove_response_header("x");
        assert_eq!(a.response_header("x"), None);
        assert_eq!(a.take_response_body(), b"{}");
        a.append_response_body(b"[]");
        assert_eq!(a.response_body, b"[]");
        a.metric(Metric::ResolverLatency(std::time::Duration::ZERO));
        assert_eq!(a.metrics.len(), 1);
    }

    #[tokio::test]
    async fn resumers_count_and_spawned_tasks_wait_for_run() {
        let mut a = FakeActions::default();
        let r = a.resumer();
        let s = FakeSpawner::new();
        s.spawn(Box::pin(async move { r.resume() }));
        assert_eq!(s.pending(), 1);
        assert_eq!(a.resumes(), 0);
        assert_eq!(s.run().await, 1);
        assert_eq!(a.resumes(), 1);
        s.spawn(Box::pin(async {}));
        s.drop_all();
        assert_eq!(s.pending(), 0);
        assert!(format!("{s:?}").contains("pending"));
    }
}
