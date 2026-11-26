//! The service over in-memory gRPC connections, as Envoy's ext_proc filter
//! would call it: one stream per request.

use std::io;

use hyper_util::rt::TokioIo;
use tokio_stream::StreamExt as _;
use tonic::transport::{Channel, Endpoint};

use super::*;
use crate::pb::{ExternalProcessorClient, processing_response::Response as R};
use crate::stream::tests::{body, headers, headers_answer, rig, set, sets, status_of};

/// A client over one in-memory connection to `service`, and a sender that
/// stops the server.
async fn client<Rs: Resolver + Send + Sync + 'static>(
    service: Service<Rs>,
) -> (
    ExternalProcessorClient<Channel>,
    tokio::sync::oneshot::Sender<()>,
) {
    let (ours, theirs) = tokio::io::duplex(1 << 20);
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let incoming = tokio_stream::once(Ok::<_, io::Error>(theirs)).chain(tokio_stream::pending());
    tokio::spawn(serve(service, incoming, async {
        let _ = stopped.await;
    }));
    let mut ours = Some(ours);
    let channel = Endpoint::from_static("http://extproc")
        .connect_with_connector(tower::service_fn(move |_| {
            let io = ours
                .take()
                .ok_or_else(|| io::Error::other("one connection"));
            async move { io.map(TokioIo::new) }
        }))
        .await
        .unwrap();
    (ExternalProcessorClient::new(channel), stop)
}

#[tokio::test]
async fn a_miss_and_a_held_body_are_answered_over_grpc() {
    let r = rig();
    let service = Service::new(r.brain.clone(), r.metrics.clone(), false);
    assert!(format!("{service:?}").contains("decision_header"));
    let (mut c, stop) = client(service).await;
    let (tx, rx) = mpsc::channel(4);
    tx.send(headers(
        "POST",
        "/v2/namespaces/orders",
        "nokms-acme",
        false,
    ))
    .await
    .unwrap();
    let mut answers = c
        .process(ReceiverStream::new(rx))
        .await
        .unwrap()
        .into_inner();
    let first = answers.message().await.unwrap().unwrap();
    let common = headers_answer(std::slice::from_ref(&first)).0;
    assert_eq!(
        set(&sets(common.header_mutation.as_ref()), ":path"),
        Some("/v2/namespaces/t_nokms-acme__orders")
    );
    tx.send(body(br#"{"upsert_rows":[]}"#, true)).await.unwrap();
    let second = answers.message().await.unwrap().unwrap();
    assert!(
        matches!(second.response, Some(R::RequestBody(_))),
        "{second:?}"
    );
    // Envoy ends the stream; the service ends its side.
    drop(tx);
    assert!(answers.message().await.unwrap().is_none());
    let _ = stop.send(());
}

#[tokio::test]
async fn a_local_reply_closes_the_answer_stream() {
    let r = rig();
    let (mut c, _stop) = client(Service::new(r.brain.clone(), r.metrics.clone(), false)).await;
    let (tx, rx) = mpsc::channel(4);
    tx.send(headers("GET", "/v1/nope", "acme", true))
        .await
        .unwrap();
    let mut answers = c
        .process(ReceiverStream::new(rx))
        .await
        .unwrap()
        .into_inner();
    let reply = answers.message().await.unwrap().unwrap();
    assert_eq!(status_of(std::slice::from_ref(&reply)), 404);
    assert!(
        answers.message().await.unwrap().is_none(),
        "no more answers"
    );
    let text = r.metrics.render(&r.brain.cache().stats());
    assert!(
        text.contains("tpx_local_replies_total{code=\"route_not_supported\"} 1"),
        "{text}"
    );
}

#[tokio::test]
async fn the_binary_wiring_serves_without_a_resolver_and_reports_it_down() {
    let dir = tempfile::tempdir().unwrap();
    let key = dir.path().join("key");
    std::fs::write(&key, "k\n").unwrap();
    let mut config = tpx_filter::FilterConfig {
        resolver_socket: dir.path().join("absent.sock").display().to_string(),
        ..tpx_filter::FilterConfig::default()
    };
    config
        .credential_files
        .insert("tpuf-local".into(), key.display().to_string());
    let (service, render) = crate::start(&config).unwrap();
    let (mut c, stop) = client(service).await;
    let (tx, rx) = mpsc::channel(4);
    tx.send(headers("POST", "/v2/namespaces/o/query", "acme", false))
        .await
        .unwrap();
    let mut answers = c
        .process(ReceiverStream::new(rx))
        .await
        .unwrap()
        .into_inner();
    let reply = answers.message().await.unwrap().unwrap();
    assert_eq!(status_of(std::slice::from_ref(&reply)), 503);
    assert!(
        render().contains("tpx_requests_total{route=\"query\",outcome=\"resolver_unavailable\"} 1")
    );
    let _ = stop.send(());
    config.credential_files.insert("bad".into(), "/nope".into());
    assert!(
        crate::start(&config)
            .err()
            .unwrap()
            .contains("credential_files[bad]")
    );
}

#[tokio::test]
async fn p17_ac4_binding_sets_the_mode_replaces_a_stale_socket_and_reports_failures() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("e.sock");
    drop(bind_socket(&path, 0o660).unwrap());
    assert!(path.exists(), "left behind, as after a crash");
    drop(bind_socket(&path, 0o666).unwrap());
    // P17-AC4: the socket has the mode asked for, not the umask's.
    let mode =
        std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(&path).unwrap().permissions())
            & 0o777;
    assert_eq!(mode, 0o666);
    assert!(bind_socket(&dir.path().join("missing/e.sock"), 0o660).is_err());
    let not_a_socket = dir.path().join("dir");
    std::fs::create_dir(&not_a_socket).unwrap();
    assert!(bind_socket(&not_a_socket, 0o660).is_err());
}

#[test]
fn the_spawner_runs_tasks_on_its_runtime() {
    let rt = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    let (tx, rx) = tokio::sync::oneshot::channel();
    tpx_filter::Spawn::spawn(
        &TokioSpawner(rt.handle().clone()),
        Box::pin(async move {
            let _ = tx.send(7);
        }),
    );
    assert_eq!(rt.block_on(rx).unwrap(), 7);
    assert!(format!("{:?}", TokioSpawner(rt.handle().clone())).contains("TokioSpawner"));
}
