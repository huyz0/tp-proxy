use tpx_core::{Refusal, Unavailable};
use tpx_resolver::{decode_response, route_to_proto};

use super::*;

fn call(tenant: Option<&str>, ns: &str) -> proto::ResolveRequest {
    let route = if ns.is_empty() {
        tpx_core::Route::List
    } else {
        tpx_core::Route::Write
    };
    proto::ResolveRequest {
        headers: tenant
            .map(|t| proto::Header {
                name: "x-tenant".to_owned(),
                value: Bytes::copy_from_slice(t.as_bytes()),
            })
            .into_iter()
            .collect(),
        logical_namespace: ns.to_owned(),
        route: route_to_proto(route).into(),
        request_id: String::new(),
    }
}

async fn resolve(
    m: &MockResolver,
    req: proto::ResolveRequest,
) -> Result<proto::ResolveResponse, Status> {
    m.resolve(Request::new(req)).await.map(Response::into_inner)
}

/// P05-AC6: `nokms-acme` gets a grant without `kms`; `noctx-acme` a key
/// with an empty context. Decoded by the real client's decoder.
#[tokio::test]
async fn p05_ac6_nokms_has_no_kms_and_noctx_has_an_empty_context() {
    let m = MockResolver::default();
    let nokms = resolve(&m, call(Some("nokms-acme"), "orders"))
        .await
        .unwrap();
    let nokms = decode_response(nokms, tpx_core::Route::Write).unwrap();
    assert!(nokms.grant.kms.is_none());
    let noctx = resolve(&m, call(Some("noctx-acme"), "orders"))
        .await
        .unwrap();
    let noctx = decode_response(noctx, tpx_core::Route::Write).unwrap();
    let kms = noctx.grant.kms.unwrap();
    assert!(!kms.key_name().is_empty());
    assert!(kms.encryption_context().is_empty());
    assert_eq!(m.calls(), 2);
}

#[tokio::test]
async fn a_full_grant_names_the_physical_namespace_and_list_prefix() {
    let m = MockResolver::default();
    let r = resolve(&m, call(Some("acme"), "orders")).await.unwrap();
    let r = decode_response(r, tpx_core::Route::Write).unwrap();
    assert_eq!(
        r.grant.physical_namespace.unwrap().as_str(),
        "t_acme__orders"
    );
    assert_eq!(r.grant.region.as_str(), "local");
    let list = resolve(&m, call(Some("acme"), "")).await.unwrap();
    let list = decode_response(list, tpx_core::Route::List).unwrap();
    assert_eq!(list.grant.list_prefix.unwrap().as_str(), "t_acme__");
}

#[tokio::test]
async fn refusals_and_failures_carry_the_contract_codes() {
    let m = MockResolver::default();
    let code = |r: Result<_, Status>| r.unwrap_err().code();
    assert_eq!(
        code(resolve(&m, call(Some("refuse-x"), "o")).await),
        tonic::Code::PermissionDenied
    );
    assert_eq!(
        code(resolve(&m, call(Some("boom-x"), "o")).await),
        tonic::Code::Unavailable
    );
    assert_eq!(
        code(resolve(&m, call(None, "o")).await),
        tonic::Code::Unauthenticated
    );
    assert_eq!(
        code(resolve(&m, call(Some("a!b"), "o")).await),
        tonic::Code::InvalidArgument
    );
    let mut unknown = call(Some("acme"), "o");
    unknown.route = 0;
    assert_eq!(
        code(resolve(&m, unknown).await),
        tonic::Code::InvalidArgument
    );
    assert_eq!(m.calls(), 5, "refusals are counted too");
    let watch = m
        .watch_invalidations(Request::new(proto::WatchRequest {}))
        .await;
    assert!(watch.is_ok(), "the mock offers the watch since P17");
}

#[tokio::test(start_paused = true)]
async fn slow_tenants_answer_after_their_delay() {
    let m = MockResolver::default();
    let slow = resolve(&m, call(Some("slow-200-acme"), "o"));
    let early = tokio::time::timeout(std::time::Duration::from_millis(199), slow).await;
    assert!(early.is_err(), "answered before 200 ms");
    let slow = resolve(&m, call(Some("slow-200-acme"), "o"));
    let on_time = tokio::time::timeout(std::time::Duration::from_millis(201), slow).await;
    assert!(on_time.unwrap().is_ok());
}

#[test]
fn every_error_maps_back_to_the_code_the_client_maps_from() {
    let cases = [
        ResolveError::Refused(Refusal::Unauthenticated),
        ResolveError::Refused(Refusal::PermissionDenied),
        ResolveError::Refused(Refusal::NotFound),
        ResolveError::Refused(Refusal::InvalidArgument),
        ResolveError::Unavailable(Unavailable::DeadlineExceeded),
        ResolveError::Unavailable(Unavailable::NotConnected),
    ];
    for e in cases {
        assert_eq!(tpx_resolver::map_status(status_for(e).code()), e, "{e:?}");
    }
    let bad = ResolveError::InvalidGrant(tpx_core::GrantDefect::MissingCredential);
    assert_eq!(status_for(bad).code(), tonic::Code::Unavailable);
}

#[test]
fn the_side_port_counts_and_resets() {
    let m = MockResolver::default();
    m.calls.store(3, Ordering::Relaxed);
    assert_eq!(
        calls_reply(&Method::GET, "/_mock/calls", &m),
        (StatusCode::OK, "{\"calls\":3}".to_owned())
    );
    assert_eq!(
        calls_reply(&Method::DELETE, "/_mock/calls", &m).0,
        StatusCode::OK
    );
    assert_eq!(m.calls(), 0);
    assert_eq!(
        calls_reply(&Method::GET, "/other", &m).0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        calls_reply(&Method::POST, "/_mock/calls", &m).0,
        StatusCode::NOT_FOUND
    );
}

#[test]
fn arguments_have_defaults_and_bad_ones_are_named() {
    let args = |a: &[&str]| Config::from_args(a.iter().map(|s| (*s).to_owned()));
    let d = args(&[]).unwrap();
    assert_eq!(d.socket, PathBuf::from(DEFAULT_SOCKET));
    assert_eq!(d.calls_addr.to_string(), DEFAULT_CALLS_ADDR);
    let c = args(&["--socket", "/tmp/r.sock", "--calls-addr", "127.0.0.1:0"]).unwrap();
    assert_eq!(c.socket, PathBuf::from("/tmp/r.sock"));
    assert_eq!(c.calls_addr.port(), 0);
    assert!(args(&["--socket"]).unwrap_err().contains("needs a value"));
    assert!(args(&["--port", "1"]).unwrap_err().contains("--port"));
    assert!(
        args(&["--calls-addr", "nope"])
            .unwrap_err()
            .contains("HOST:PORT")
    );
}

/// Serves the mock over one in-memory duplex for gRPC and one for the side
/// port, and returns the client ends.
fn serve_in_memory(m: &MockResolver) -> (tokio::io::DuplexStream, tokio::io::DuplexStream) {
    let (grpc_ours, grpc_theirs) = tokio::io::duplex(64 * 1024);
    let (calls_ours, calls_theirs) = tokio::io::duplex(4096);
    // Like a listener, the gRPC side never ends; serve returns when it does.
    let grpc = tokio_stream::once(Ok(grpc_theirs)).chain(tokio_stream::pending());
    tokio::spawn(serve(m.clone(), grpc, tokio_stream::once(Ok(calls_theirs))));
    (grpc_ours, calls_ours)
}

#[tokio::test]
async fn serves_grpc_and_the_side_port_on_any_stream() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tpx_resolver::proto::tenant_resolver_client::TenantResolverClient;

    let m = MockResolver::default();
    let (grpc, mut calls) = serve_in_memory(&m);
    let mut grpc = Some(grpc);
    let channel = tonic::transport::Endpoint::from_static("http://mock")
        .connect_with_connector(tower::service_fn(move |_| {
            let io = grpc
                .take()
                .ok_or_else(|| io::Error::other("one connection"));
            async move { io.map(TokioIo::new) }
        }))
        .await
        .unwrap();
    let mut client = TenantResolverClient::new(channel);
    let r = client.resolve(call(Some("acme"), "o")).await.unwrap();
    assert_eq!(r.into_inner().tenant_id, "acme");

    calls
        .write_all(b"GET /_mock/calls HTTP/1.1\r\nhost: m\r\nconnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut reply = String::new();
    calls.read_to_string(&mut reply).await.unwrap();
    assert!(reply.starts_with("HTTP/1.1 200 OK"), "{reply}");
    assert!(reply.contains("application/json"), "{reply}");
    assert!(reply.ends_with("{\"calls\":1}"), "{reply}");
}

/// The side port pushes an invalidation to every open watch, and none
/// when nobody watches.
#[tokio::test]
async fn an_invalidation_posted_to_the_side_port_reaches_the_watch() {
    use tpx_resolver::proto::tenant_resolver_client::TenantResolverClient;

    let m = MockResolver::default();
    let (grpc, _calls) = serve_in_memory(&m);
    let mut grpc = Some(grpc);
    let channel = tonic::transport::Endpoint::from_static("http://mock")
        .connect_with_connector(tower::service_fn(move |_| {
            let io = grpc
                .take()
                .ok_or_else(|| io::Error::other("one connection"));
            async move { io.map(TokioIo::new) }
        }))
        .await
        .unwrap();
    assert_eq!(m.invalidate("acme", ""), 0, "nobody watches yet");
    let mut client = TenantResolverClient::new(channel);
    let mut watch = client
        .watch_invalidations(proto::WatchRequest {})
        .await
        .unwrap()
        .into_inner();
    let pushed = |path| calls_reply(&Method::POST, path, &m);
    assert_eq!(
        pushed("/_mock/invalidate/acme/orders"),
        (StatusCode::OK, "{\"watchers\":1}".to_owned())
    );
    assert_eq!(pushed("/_mock/invalidate/acme").0, StatusCode::OK);
    let one = watch.message().await.unwrap().unwrap();
    assert_eq!(
        (one.tenant_id.as_str(), one.logical_namespace.as_str()),
        ("acme", "orders")
    );
    let all = watch.message().await.unwrap().unwrap();
    assert_eq!(
        (all.tenant_id.as_str(), all.logical_namespace.as_str()),
        ("acme", "")
    );
}

#[tokio::test]
async fn a_failed_side_connection_does_not_stop_the_counter() {
    let m = MockResolver::default();
    let (ours, theirs) = tokio::io::duplex(1024);
    let conns = tokio_stream::iter([Err(io::Error::other("accept failed")), Ok(theirs)]);
    let side = tokio::spawn(serve_calls(m.clone(), conns));
    drop(ours);
    side.await.unwrap();
}

#[tokio::test]
async fn binding_replaces_a_stale_socket_and_reports_real_failures() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("r.sock");
    let first = bind_socket(&path).unwrap();
    drop(first);
    // The file is left behind, as after a crash; binding again replaces it.
    assert!(path.exists());
    let _second = bind_socket(&path).unwrap();
    assert!(bind_socket(&dir.path().join("missing/r.sock")).is_err());
    // A directory cannot be removed as a stale socket.
    let sub = dir.path().join("dir");
    std::fs::create_dir(&sub).unwrap();
    assert!(bind_socket(&sub).is_err());
}

#[tokio::test]
async fn serve_returns_when_the_grpc_side_ends() {
    let grpc = tokio_stream::empty::<io::Result<tokio::io::DuplexStream>>();
    let calls = tokio_stream::pending::<io::Result<tokio::io::DuplexStream>>();
    serve(MockResolver::default(), grpc, calls).await.unwrap();
}
