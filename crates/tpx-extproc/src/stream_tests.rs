//! The stream over the real brain, a real runtime and the fake resolver:
//! what Envoy would be answered, message by message.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::Notify;
use tpx_cache::{Cache, CacheConfig};
use tpx_core::{FakeClock, SecretString};
use tpx_filter::{Brain, FilterConfig};
use tpx_testkit::FakeResolver;

use super::*;
use crate::TokioSpawner;
use crate::metrics::Metrics;
use crate::pb::{
    BodySendMode, HeaderMap, HeaderMutation, HeaderSendMode, HeaderValue, HttpBody, HttpHeaders,
    HttpTrailers, ImmediateResponse,
};

pub(crate) const KEY: &str = "tpuf-upstream-key";

pub(crate) struct Rig {
    pub(crate) brain: Arc<Brain<FakeResolver>>,
    pub(crate) resolver: Arc<FakeResolver>,
    pub(crate) metrics: Arc<Metrics>,
    pub(crate) decision: bool,
}

pub(crate) fn rig_with(decision: bool) -> Rig {
    let clock = Arc::new(FakeClock::new());
    let resolver = Arc::new(FakeResolver::new());
    let config = FilterConfig {
        decision_header: decision,
        ..FilterConfig::default()
    };
    let keys = [("tpuf-local".to_owned(), SecretString::from(KEY.to_owned()))];
    let brain = Brain::new(
        Cache::new(CacheConfig::default(), clock.clone()),
        Arc::clone(&resolver),
        Arc::new(TokioSpawner(tokio::runtime::Handle::current())),
        clock,
        config.settings(keys.into()),
    );
    Rig {
        brain,
        resolver,
        metrics: Arc::new(Metrics::default()),
        decision,
    }
}

pub(crate) fn rig() -> Rig {
    rig_with(false)
}

/// One stream and its wake.
pub(crate) struct S {
    pub(crate) s: Stream<FakeResolver>,
    wake: Arc<Notify>,
}

impl S {
    pub(crate) fn new(rig: &Rig) -> Self {
        let wake = Arc::new(Notify::new());
        let a = ExtProcActions::new(Arc::clone(&wake), Arc::clone(&rig.metrics));
        Self {
            s: Stream::new(rig.brain.filter(), a, rig.decision),
            wake,
        }
    }

    /// Send `msg`; answers given at once.
    pub(crate) fn send(&mut self, msg: ProcessingRequest) -> Vec<ProcessingResponse> {
        let mut out = Vec::new();
        self.s.on_message(msg, &mut out);
        out
    }

    /// Wait for the stream's wake and handle it.
    pub(crate) async fn woken(&mut self) -> Vec<ProcessingResponse> {
        tokio::time::timeout(Duration::from_secs(5), self.wake.notified())
            .await
            .expect("the resolve woke the stream");
        let mut out = Vec::new();
        self.s.on_wake(&mut out);
        out
    }

    /// Send `msg`, and if it is not answered at once, wait for the wake.
    pub(crate) async fn call(&mut self, msg: ProcessingRequest) -> Vec<ProcessingResponse> {
        let out = self.send(msg);
        if out.is_empty() && !self.s.finished() {
            return self.woken().await;
        }
        out
    }
}

fn map(headers: &[(&str, &str)]) -> HeaderMap {
    HeaderMap {
        headers: headers
            .iter()
            .map(|(k, v)| HeaderValue {
                key: (*k).into(),
                value: String::new(),
                raw_value: v.as_bytes().to_vec(),
            })
            .collect(),
    }
}

pub(crate) fn msg(r: Request) -> ProcessingRequest {
    ProcessingRequest {
        request: Some(r),
        ..ProcessingRequest::default()
    }
}

pub(crate) fn headers(method: &str, path: &str, tenant: &str, eos: bool) -> ProcessingRequest {
    headers_with(method, path, &[("x-tenant", tenant)], eos)
}

pub(crate) fn headers_with(
    method: &str,
    path: &str,
    extra: &[(&str, &str)],
    eos: bool,
) -> ProcessingRequest {
    let mut h = vec![
        (":method", method),
        (":path", path),
        (":authority", "tpuf"),
        ("authorization", "Bearer client-token"),
    ];
    h.extend_from_slice(extra);
    msg(Request::RequestHeaders(HttpHeaders {
        headers: Some(map(&h)),
        end_of_stream: eos,
        ..HttpHeaders::default()
    }))
}

pub(crate) fn body(bytes: &[u8], eos: bool) -> ProcessingRequest {
    msg(Request::RequestBody(HttpBody {
        body: bytes.to_vec(),
        end_of_stream: eos,
        ..HttpBody::default()
    }))
}

pub(crate) fn trailers() -> ProcessingRequest {
    msg(Request::RequestTrailers(HttpTrailers::default()))
}

pub(crate) fn response_headers(
    status: &str,
    extra: &[(&str, &str)],
    eos: bool,
) -> ProcessingRequest {
    let mut h = vec![(":status", status)];
    h.extend_from_slice(extra);
    msg(Request::ResponseHeaders(HttpHeaders {
        headers: Some(map(&h)),
        end_of_stream: eos,
        ..HttpHeaders::default()
    }))
}

pub(crate) fn response_body(bytes: &[u8]) -> ProcessingRequest {
    msg(Request::ResponseBody(HttpBody {
        body: bytes.to_vec(),
        end_of_stream: true,
        ..HttpBody::default()
    }))
}

/// The one answer to a request headers message.
pub(crate) fn headers_answer(out: &[ProcessingResponse]) -> (&CommonResponse, &ProcessingResponse) {
    assert_eq!(out.len(), 1, "{out:?}");
    match &out[0].response {
        Some(Response::RequestHeaders(h)) => (h.response.as_ref().unwrap(), &out[0]),
        other => panic!("not a headers answer: {other:?}"),
    }
}

pub(crate) fn immediate_of(out: &[ProcessingResponse]) -> &ImmediateResponse {
    match out.last().and_then(|r| r.response.as_ref()) {
        Some(Response::ImmediateResponse(i)) => i,
        other => panic!("not an immediate response: {other:?}"),
    }
}

pub(crate) fn status_of(out: &[ProcessingResponse]) -> i32 {
    immediate_of(out).status.unwrap().code
}

/// Sets as `(name, value)` and removals, from a mutation.
pub(crate) fn sets(m: Option<&HeaderMutation>) -> Vec<(String, String)> {
    m.map(|m| {
        m.set_headers
            .iter()
            .map(|o| {
                let h = o.header.as_ref().unwrap();
                (
                    h.key.clone(),
                    String::from_utf8(h.raw_value.clone()).unwrap(),
                )
            })
            .collect()
    })
    .unwrap_or_default()
}

pub(crate) fn set<'a>(sets: &'a [(String, String)], name: &str) -> Option<&'a str> {
    sets.iter()
        .find(|(n, _)| n == name)
        .map(|(_, v)| v.as_str())
}

/// Each body answer's mutation: `None` unchanged, `Some(bytes)` replaced
/// (a cleared body is empty).
pub(crate) fn body_answers(out: &[ProcessingResponse]) -> Vec<Option<Vec<u8>>> {
    out.iter()
        .map(|r| match &r.response {
            Some(Response::RequestBody(b)) => {
                match b.response.as_ref().unwrap().body_mutation.as_ref() {
                    None => None,
                    Some(m) => match m.mutation.as_ref().unwrap() {
                        Mutation::Body(b) => Some(b.clone()),
                        Mutation::ClearBody(true) => Some(Vec::new()),
                        other => panic!("{other:?}"),
                    },
                }
            }
            other => panic!("not a body answer: {other:?}"),
        })
        .collect()
}

pub(crate) fn member(t: &str) -> String {
    format!(
        r#""encryption":{{"mode":"customer-managed","key_name":"arn:aws:kms:local:000000000000:key/{t}","encryption_context":{{"tenant":"{t}"}}}}"#
    )
}

#[tokio::test]
async fn a_miss_is_answered_on_wake_and_a_hit_at_once() {
    let rig = rig();
    let mut s = S::new(&rig);
    let path = "/v2/namespaces/orders/query";
    assert!(s.send(headers("POST", path, "acme", false)).is_empty());
    let out = s.woken().await;
    let (c, r) = headers_answer(&out);
    let set_ = sets(c.header_mutation.as_ref());
    assert_eq!(
        set(&set_, ":path"),
        Some("/v2/namespaces/t_acme__orders/query")
    );
    assert_eq!(set(&set_, CREDENTIAL_HEADER), Some(KEY));
    assert_eq!(set(&set_, "x-tpx-cluster"), Some("local"));
    assert_eq!(set(&set_, "x-tpx-tenant"), Some("acme"));
    assert_eq!(set(&set_, ":authority"), None, "unchanged headers stay out");
    let removed = &c.header_mutation.as_ref().unwrap().remove_headers;
    assert!(removed.iter().any(|h| h == "authorization"), "{removed:?}");
    assert!(c.clear_route_cache);
    assert_eq!(r.mode_override, None, "a query needs one round trip");
    // The second is decided at once.
    let mut s = S::new(&rig);
    let out = s.send(headers("POST", path, "acme", false));
    assert_eq!(
        set(
            &sets(headers_answer(&out).0.header_mutation.as_ref()),
            CREDENTIAL_HEADER
        ),
        Some(KEY)
    );
    assert_eq!(rig.resolver.calls(), 1);
}

#[tokio::test]
async fn local_replies_are_immediate_and_end_the_stream() {
    let rig = rig();
    let mut s = S::new(&rig);
    let out = s.send(headers("GET", "/v1/nope", "acme", true));
    let i = immediate_of(&out);
    assert_eq!(i.status.unwrap().code, 404);
    assert_eq!(i.details, "tpx_local_reply");
    assert!(String::from_utf8_lossy(&i.body).contains("route_not_supported"));
    assert!(s.s.finished());
    assert!(
        s.send(body(b"{}", true)).is_empty(),
        "nothing after the reply"
    );
    let mut out = Vec::new();
    s.s.on_wake(&mut out);
    assert!(out.is_empty());
    // A refusal arrives on wake.
    let mut s = S::new(&rig);
    let out = s
        .call(headers("POST", "/v2/namespaces/o/query", "refuse-x", false))
        .await;
    assert_eq!(status_of(&out), 403);
    rig.resolver.set_down(true);
    let mut s = S::new(&rig);
    let out = s
        .call(headers("POST", "/v2/namespaces/o/query", "acme2", false))
        .await;
    assert_eq!(status_of(&out), 503);
}

#[tokio::test]
async fn a_clients_own_credential_header_never_survives() {
    let rig = rig();
    let mut s = S::new(&rig);
    let out = s
        .call(headers_with(
            "POST",
            "/v2/namespaces/o/query",
            &[("x-tenant", "acme"), (CREDENTIAL_HEADER, "forged")],
            false,
        ))
        .await;
    let c = headers_answer(&out).0;
    let m = c.header_mutation.as_ref().unwrap();
    assert_eq!(set(&sets(Some(m)), CREDENTIAL_HEADER), Some(KEY));
    assert!(!m.remove_headers.iter().any(|h| h == CREDENTIAL_HEADER));
}

#[tokio::test]
async fn the_decision_header_asks_for_response_headers_and_sets_it() {
    let rig = rig_with(true);
    let mut s = S::new(&rig);
    let out = s
        .call(headers(
            "POST",
            "/v2/namespaces/o/query",
            "region-b-acme",
            false,
        ))
        .await;
    let mode = headers_answer(&out).1.mode_override.unwrap();
    assert_eq!(mode.response_header_mode, i32::from(HeaderSendMode::Send));
    assert_eq!(mode.request_body_mode, i32::from(BodySendMode::None));
    let out = s.send(response_headers("200", &[], false));
    let Some(Response::ResponseHeaders(h)) = &out[0].response else {
        panic!("{out:?}")
    };
    let set_ = sets(h.response.as_ref().unwrap().header_mutation.as_ref());
    assert_eq!(
        set(&set_, "x-tpx-decision"),
        Some("route=query; cache=miss; region=b")
    );
}

#[path = "stream_capture_tests.rs"]
mod capture;
