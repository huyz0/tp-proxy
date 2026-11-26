//! A captured write through the stream (ADR 0037): held at its headers
//! until the bridge takes it, its 2xx held until the bridge acknowledges,
//! and each hold tells Envoy to wait.

use std::sync::Arc;

use tokio::sync::{Notify, mpsc};
use tpx_cache::{Cache, CacheConfig};
use tpx_core::{FakeClock, SecretString};
use tpx_filter::{Ack, Brain, CaptureEvent, FilterConfig};
use tpx_testkit::FakeResolver;

use super::super::*;
use super::{body, body_answers, headers_answer, headers_with, response_headers};
use crate::TokioSpawner;
use crate::capture::{Bridge, Captures};
use crate::metrics::Metrics;
use crate::pb::{BodySendMode, HeaderSendMode};

fn captured_stream(metrics: &Arc<Metrics>) -> (Stream<FakeResolver>, Arc<Notify>) {
    captured_stream_with(metrics, br#"{"capture":{}}"#)
}

fn captured_stream_with(
    metrics: &Arc<Metrics>,
    config: &[u8],
) -> (Stream<FakeResolver>, Arc<Notify>) {
    let clock = Arc::new(FakeClock::new());
    let config = FilterConfig::parse(config).unwrap();
    let keys = [("tpuf-local".to_owned(), SecretString::from("k".to_owned()))];
    let brain = Brain::new_shared_budget(
        Cache::new(CacheConfig::default(), clock.clone()),
        Arc::new(FakeResolver::new()),
        Arc::new(TokioSpawner(tokio::runtime::Handle::current())),
        clock,
        config.settings(keys.into()),
    );
    let wake = Arc::new(Notify::new());
    let mut a = ExtProcActions::new(Arc::clone(&wake), Arc::clone(metrics));
    // The stream's own events are fed by hand below; what the task sends
    // for this unreachable bridge is dropped.
    let (events, _) = mpsc::unbounded_channel();
    a.captures = Some(Captures::new(Bridge::new("127.0.0.1:1"), events));
    (Stream::new(brain.filter(), a, false), wake)
}

fn extended_by(out: &[ProcessingResponse]) -> Option<i64> {
    match out {
        [r] if r.response.is_none() => r.override_message_timeout.map(|d| d.seconds),
        _ => None,
    }
}

/// P17-AC5: a captured write on the ext_proc backend is held at its
/// headers until the bridge takes its stream, its 2xx is held until the
/// bridge acknowledges, and Envoy is told to wait past its message
/// timeout for each.
#[tokio::test]
async fn p17_ac5_a_captured_write_waits_for_the_bridge_and_its_2xx_for_the_ack() {
    let metrics = Arc::new(Metrics::default());
    let (mut s, wake) = captured_stream(&metrics);
    let rows = br#"{"upsert_rows":[{"id":1}]}"#;
    let len = rows.len().to_string();
    let mut out = Vec::new();
    let h = headers_with(
        "POST",
        "/v2/namespaces/orders",
        &[("x-tenant", "nokms-acme"), ("content-length", &len)],
        false,
    );
    s.on_message(h, &mut out);
    assert!(out.is_empty(), "a miss waits for its resolve");
    tokio::time::timeout(std::time::Duration::from_secs(5), wake.notified())
        .await
        .unwrap();
    s.on_wake(&mut out);
    // Held for the bridge: the larger of admit (5 s) and ack (15 s), and 1.
    assert_eq!(extended_by(&out), Some(16), "{out:?}");

    out.clear();
    s.on_capture(1, CaptureEvent::Headers(200), &mut out);
    let (_, r) = headers_answer(&out);
    let mode = r.mode_override.unwrap();
    assert_eq!(mode.request_body_mode, i32::from(BodySendMode::Streamed));
    assert_eq!(mode.response_header_mode, i32::from(HeaderSendMode::Send));

    out.clear();
    s.on_message(body(rows, true), &mut out);
    assert_eq!(body_answers(&out), [None]);

    out.clear();
    s.on_message(response_headers("200", &[], false), &mut out);
    assert_eq!(extended_by(&out), Some(16), "the 2xx waits: {out:?}");

    out.clear();
    s.on_capture(1, CaptureEvent::Read(rows.len() as u64), &mut out);
    assert!(out.is_empty(), "a read report releases nothing held");
    s.on_capture(
        1,
        CaptureEvent::Done {
            ack: Some(Ack::Spooled),
        },
        &mut out,
    );
    assert!(
        matches!(out.as_slice(), [r] if matches!(r.response, Some(Response::ResponseHeaders(_)))),
        "{out:?}"
    );
    s.complete();
    let text = metrics.render(&tpx_cache::CacheStats::default());
    assert!(
        text.contains("tpx_capture_total{event=\"admitted\"} 1"),
        "{text}"
    );
}

/// Envoy restarts its message timer for every message it sends, so each
/// one that arrives while the body is held for the window is answered with
/// its own override, and one that releases nothing new gets none twice.
#[tokio::test]
async fn every_message_during_a_hold_is_extended() {
    let metrics = Arc::new(Metrics::default());
    let config = br#"{"capture":{"stream_window_bytes":65536}}"#;
    let (mut s, wake) = captured_stream_with(&metrics, config);
    let chunk = vec![b' '; 100 << 10];
    let len = (3 * chunk.len()).to_string();
    let mut out = Vec::new();
    let h = headers_with(
        "POST",
        "/v2/namespaces/orders",
        &[("x-tenant", "nokms-acme"), ("content-length", &len)],
        false,
    );
    s.on_message(h, &mut out);
    tokio::time::timeout(std::time::Duration::from_secs(5), wake.notified())
        .await
        .unwrap();
    s.on_wake(&mut out);
    s.on_capture(1, CaptureEvent::Headers(200), &mut out);
    out.clear();
    // Sent, and past the window: the next chunk is held.
    s.on_message(body(&chunk, false), &mut out);
    assert_eq!(body_answers(&out), [None]);
    out.clear();
    s.on_message(body(&chunk, false), &mut out);
    assert_eq!(extended_by(&out), Some(16), "held for the window: {out:?}");
    out.clear();
    s.on_message(body(&chunk, false), &mut out);
    assert_eq!(extended_by(&out), Some(16), "the next chunk: {out:?}");
    out.clear();
    s.on_capture(1, CaptureEvent::Read(chunk.len() as u64), &mut out);
    assert!(
        extended_by(&out).is_none(),
        "no message, no override: {out:?}"
    );
    s.complete();
}

#[tokio::test]
async fn an_uncaptured_request_is_never_extended() {
    let metrics = Arc::new(Metrics::default());
    let (mut s, wake) = captured_stream(&metrics);
    let mut out = Vec::new();
    s.on_message(
        headers_with("GET", "/v1/namespaces", &[("x-tenant", "acme")], true),
        &mut out,
    );
    if out.is_empty() {
        tokio::time::timeout(std::time::Duration::from_secs(5), wake.notified())
            .await
            .unwrap();
        s.on_wake(&mut out);
    }
    headers_answer(&out);
}

#[test]
fn envoy_lets_the_service_extend_as_far_as_it_asks() {
    assert_eq!(
        MAX_HOLD.as_secs(),
        tpx_testkit::envoy::MAX_MESSAGE_TIMEOUT_SECS
    );
}
