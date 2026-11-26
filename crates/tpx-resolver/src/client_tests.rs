//! Tier 1: the client over an in-memory duplex stream, with Tokio's clock
//! paused, so a sleeping resolver costs no real time and binds no socket.

use std::collections::BTreeMap;
use std::sync::Mutex;

use hyper_util::rt::TokioIo;
use tokio_stream::wrappers::ReceiverStream;
use tonic::{Request, Response, Status};
use tpx_core::{
    FakeClock, GrantDefect, Header, KeyHeadersError, LogicalNamespace, Refusal, Route, SecretBytes,
};

use super::*;
use crate::proto;
use crate::proto::tenant_resolver_server::{TenantResolver, TenantResolverServer};

/// What the test resolver does with a call.
#[derive(Clone, Copy)]
enum Act {
    Answer,
    Refuse,
    Sleep(Duration),
    NoKeyHeaders,
}

/// Every request the test resolver saw: route, namespace, header names, the
/// `x-tenant` value and whether `grpc-timeout` was set.
type Seen = Arc<Mutex<Vec<(i32, String, Vec<String>, Vec<u8>, bool)>>>;

struct TestResolver {
    act: Act,
    seen: Seen,
    /// Pushed on each `WatchInvalidations`, which then ends; `None`
    /// answers `UNIMPLEMENTED`.
    pushes: Option<Vec<proto::Invalidation>>,
}

fn answer() -> proto::ResolveResponse {
    proto::ResolveResponse {
        tenant_id: "acme".to_owned(),
        key_headers: vec!["x-tenant".to_owned()],
        fingerprint_ttl_seconds: 30,
        grant: Some(proto::Grant {
            physical_namespace: "t_acme__orders".to_owned(),
            list_prefix: "t_acme__".to_owned(),
            region: "local".to_owned(),
            upstream: Some(proto::Credential {
                source: Some(proto::credential::Source::SecretRef("tpuf".to_owned())),
            }),
            kms: None,
            permissions: None,
            ttl_seconds: 60,
        }),
    }
}

#[tonic::async_trait]
impl TenantResolver for TestResolver {
    async fn resolve(
        &self,
        req: Request<proto::ResolveRequest>,
    ) -> Result<Response<proto::ResolveResponse>, Status> {
        let timeout = req.metadata().contains_key("grpc-timeout");
        let r = req.into_inner();
        let tenant = r
            .headers
            .iter()
            .find(|h| h.name == "x-tenant")
            .map(|h| h.value.to_vec())
            .unwrap_or_default();
        let names = r.headers.iter().map(|h| h.name.clone()).collect();
        self.seen
            .lock()
            .unwrap()
            .push((r.route, r.logical_namespace, names, tenant, timeout));
        match self.act {
            Act::Answer => Ok(Response::new(answer())),
            Act::Refuse => Err(Status::permission_denied("no")),
            Act::Sleep(d) => {
                tokio::time::sleep(d).await;
                Ok(Response::new(answer()))
            }
            Act::NoKeyHeaders => Ok(Response::new(proto::ResolveResponse {
                key_headers: Vec::new(),
                ..answer()
            })),
        }
    }

    type WatchInvalidationsStream = ReceiverStream<Result<proto::Invalidation, Status>>;

    async fn watch_invalidations(
        &self,
        _: Request<proto::WatchRequest>,
    ) -> Result<Response<Self::WatchInvalidationsStream>, Status> {
        let Some(pushes) = self.pushes.clone() else {
            return Err(Status::unimplemented("test"));
        };
        // A watch is recorded as route -1.
        self.seen
            .lock()
            .unwrap()
            .push((-1, String::new(), Vec::new(), Vec::new(), false));
        let (tx, rx) = tokio::sync::mpsc::channel(pushes.len().max(1));
        for p in pushes {
            tx.send(Ok(p)).await.unwrap();
        }
        Ok(Response::new(ReceiverStream::new(rx)))
    }
}

/// A client whose every connect opens a fresh duplex pair served by a
/// `TestResolver`.
fn client(act: Act) -> (GrpcResolver, Seen) {
    client_pushing(act, None)
}

fn client_pushing(act: Act, pushes: Option<Vec<proto::Invalidation>>) -> (GrpcResolver, Seen) {
    let seen = Seen::default();
    let server_seen = Arc::clone(&seen);
    let connector = tower::service_fn(move |_: Uri| {
        let (ours, theirs) = tokio::io::duplex(64 * 1024);
        let svc = TenantResolverServer::new(TestResolver {
            act,
            seen: Arc::clone(&server_seen),
            pushes: pushes.clone(),
        });
        tokio::spawn(
            tonic::transport::Server::builder()
                .add_service(svc)
                .serve_with_incoming(tokio_stream::once(Ok::<_, io::Error>(theirs))),
        );
        async move { Ok::<_, io::Error>(TokioIo::new(ours)) }
    });
    (
        GrpcResolver::with_connector(connector, DEFAULT_DEADLINE).unwrap(),
        seen,
    )
}

fn request(route: Route, ns: Option<&str>) -> ResolveRequest {
    ResolveRequest {
        headers: vec![
            Header {
                name: "x-tenant".into(),
                value: SecretBytes::from(&b"acme"[..]),
            },
            Header {
                name: ":authority".into(),
                value: SecretBytes::from(&b"tpuf.local"[..]),
            },
        ],
        logical_namespace: ns.map(|n| LogicalNamespace::parse(n).unwrap()),
        route,
        request_id: Some("r-1".to_owned()),
    }
}

#[tokio::test(start_paused = true)]
async fn resolves_over_the_channel_and_sends_every_header() {
    let (c, seen) = client(Act::Answer);
    let ok = c
        .resolve(request(Route::Query, Some("orders")))
        .await
        .unwrap();
    assert_eq!(ok.tenant.as_str(), "acme");
    assert_eq!(
        ok.grant.physical_for(Route::Query).unwrap().as_str(),
        "t_acme__orders"
    );
    // A second call reuses the channel.
    c.resolve(request(Route::List, None)).await.unwrap();
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    let (route, ns, names, tenant, timeout) = &seen[0];
    assert_eq!(*route, proto::Route::Query as i32);
    assert_eq!(ns, "orders");
    assert_eq!(names, &["x-tenant", ":authority"]);
    assert_eq!(tenant, b"acme");
    assert!(*timeout, "the deadline is sent as grpc-timeout");
    assert_eq!(seen[1].0, proto::Route::List as i32);
    assert!(seen[1].1.is_empty());
}

#[tokio::test(start_paused = true)]
async fn a_refusal_status_comes_back_refused() {
    let (c, _) = client(Act::Refuse);
    assert_eq!(
        c.resolve(request(Route::Query, Some("o")))
            .await
            .unwrap_err(),
        ResolveError::Refused(Refusal::PermissionDenied)
    );
}

#[tokio::test(start_paused = true)]
async fn an_unusable_answer_comes_back_invalid_grant() {
    let (c, _) = client(Act::NoKeyHeaders);
    assert_eq!(
        c.resolve(request(Route::Query, Some("o")))
            .await
            .unwrap_err(),
        ResolveError::InvalidGrant(GrantDefect::KeyHeaders(KeyHeadersError::Empty))
    );
}

#[tokio::test(start_paused = true)]
async fn a_slow_resolver_is_cut_off_at_the_deadline() {
    let (c, _) = client(Act::Sleep(Duration::from_millis(200)));
    // On the paused clock the outer bound fails the test if the client waits
    // for the resolver instead of giving up at its own 50 ms.
    let call = c.resolve(request(Route::Query, Some("o")));
    let err = tokio::time::timeout(Duration::from_millis(60), call)
        .await
        .expect("the client waited past its deadline")
        .unwrap_err();
    assert_eq!(
        err,
        ResolveError::Unavailable(Unavailable::DeadlineExceeded)
    );
}

#[test]
fn start_outside_a_runtime_is_an_error_not_a_panic() {
    let clock: Arc<dyn Clock> = Arc::new(FakeClock::new());
    let err = GrpcResolver::start(ResolverConfig::new("/nonexistent"), clock).unwrap_err();
    assert_eq!(err, StartError::NoRuntime);
    assert!(err.to_string().contains("Tokio runtime"));
    assert!(StartError::InvalidConfig.to_string().contains("non-zero"));
}

#[tokio::test(start_paused = true)]
async fn a_missing_socket_starts_and_fails_calls_as_unavailable() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(FakeClock::new());
    let cfg = ResolverConfig::new(dir.path().join("absent.sock"));
    assert_eq!(cfg.deadline, Duration::from_millis(50));
    let backoff = Arc::new(Backoff::new(
        clock.clone(),
        cfg.backoff_initial,
        cfg.backoff_max,
    ));
    let c = GrpcResolver::start_with_backoff(cfg, Arc::clone(&backoff)).unwrap();
    let down = ResolveError::Unavailable(Unavailable::NotConnected);
    for _ in 0..3 {
        let err = c
            .resolve(request(Route::Query, Some("o")))
            .await
            .unwrap_err();
        assert_eq!(err, down);
    }
    // Only the first call dialled; the backoff refused the others without
    // a connect, so the failure count did not grow.
    assert_eq!(backoff.failures(), 1);
    clock.advance(DEFAULT_BACKOFF_INITIAL);
    let err = c
        .resolve(request(Route::Query, Some("o")))
        .await
        .unwrap_err();
    assert_eq!(err, down);
    assert_eq!(
        backoff.failures(),
        2,
        "dialled again once the backoff ran out"
    );
}

#[tokio::test]
async fn zero_deadlines_and_backoffs_are_refused() {
    let clock: Arc<dyn Clock> = Arc::new(FakeClock::new());
    let bad = [
        ResolverConfig {
            deadline: Duration::ZERO,
            ..ResolverConfig::new("/r.sock")
        },
        ResolverConfig {
            backoff_initial: Duration::ZERO,
            ..ResolverConfig::new("/r.sock")
        },
        ResolverConfig {
            backoff_max: Duration::from_millis(1),
            ..ResolverConfig::new("/r.sock")
        },
    ];
    for cfg in bad {
        let err = GrpcResolver::start(cfg, Arc::clone(&clock)).unwrap_err();
        assert_eq!(err, StartError::InvalidConfig);
    }
}

#[test]
fn a_call_polled_outside_any_runtime_runs_on_the_clients_own() {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let (c, _) = rt.block_on(async { client(Act::Answer) });
    // Polled by an executor that is not Tokio, as Envoy's worker would: the
    // call completes on the client's runtime instead of panicking.
    let ok = bare_block_on(c.resolve(request(Route::Query, Some("o"))));
    assert!(ok.is_ok(), "{ok:?}");
}

/// A minimal executor with no Tokio context.
fn bare_block_on<F: std::future::Future>(f: F) -> F::Output {
    use std::task::{Context, Poll, Wake, Waker};
    struct Unpark(std::thread::Thread);
    impl Wake for Unpark {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    let mut f = std::pin::pin!(f);
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
        std::thread::park();
    }
}

#[test]
fn backoff_doubles_to_its_cap_and_resets_on_success() {
    let clock = Arc::new(FakeClock::new());
    let b = Backoff::new(
        clock.clone(),
        Duration::from_millis(10),
        Duration::from_millis(35),
    );
    assert!(b.admit().is_ok());
    let mut waits = BTreeMap::new();
    for n in 0..4 {
        b.failed();
        let mut waited = 0;
        while b.admit().is_err() {
            clock.advance(Duration::from_millis(1));
            waited += 1;
        }
        waits.insert(n, waited);
    }
    assert_eq!(waits.into_values().collect::<Vec<_>>(), [10, 20, 35, 35]);
    b.failed();
    assert_eq!(
        b.admit().unwrap_err().kind(),
        io::ErrorKind::ConnectionRefused
    );
    b.succeeded();
    assert!(b.admit().is_ok());
    // After a success the delay starts again from the beginning.
    b.failed();
    clock.advance(Duration::from_millis(10));
    assert!(b.admit().is_ok());
}

#[test]
fn backoff_survives_huge_failure_counts() {
    let clock = Arc::new(FakeClock::new());
    let b = Backoff::new(
        clock.clone(),
        Duration::from_secs(1),
        Duration::from_secs(5),
    );
    for _ in 0..100 {
        b.failed();
    }
    clock.advance(Duration::from_secs(5));
    assert!(b.admit().is_ok());
}

#[test]
fn timeout_text_matches_tonic() {
    assert_eq!(tonic::TimeoutExpired(()).to_string(), TIMEOUT_EXPIRED);
}

#[test]
fn only_tonics_own_timeout_counts_as_the_deadline() {
    assert_eq!(
        status_error(&Status::cancelled("Timeout expired")),
        ResolveError::Unavailable(Unavailable::DeadlineExceeded)
    );
    assert_eq!(
        status_error(&Status::cancelled("client went away")),
        ResolveError::Unavailable(Unavailable::Status(1))
    );
    assert_eq!(
        status_error(&Status::not_found("x")),
        ResolveError::Refused(Refusal::NotFound)
    );
}

#[path = "client_watch_tests.rs"]
mod watch;
