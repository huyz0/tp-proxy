//! The fakes behave like the Envoy stream and runtime they stand in for.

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
