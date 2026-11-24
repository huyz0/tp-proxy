//! The real client against the real mock over a real Unix socket, with the
//! wall clock. Behind the `integration` feature: run by `cargo xtask gate
//! P05`, not by `cargo xtask ci`, because it binds sockets and times calls.
#![cfg(feature = "integration")]
// Judging a deadline is what this tier is for, so it reads the real clock.
#![allow(clippy::disallowed_methods)]
// The helpers below are test code too; a failed setup should fail the test.
#![allow(clippy::unwrap_used)]

use std::io::{Read, Write};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio_stream::wrappers::{TcpListenerStream, UnixListenerStream};
use tpx_core::{
    Header, LogicalNamespace, Refusal, ResolveError, ResolveRequest, Resolver, Route, SecretBytes,
    SystemClock, Unavailable,
};
use tpx_mock_resolver::{MockResolver, bind_socket, serve};
use tpx_resolver::{GrpcResolver, ResolverConfig};

fn req(tenant: &str) -> ResolveRequest {
    ResolveRequest {
        headers: vec![Header {
            name: "x-tenant".into(),
            value: SecretBytes::from(tenant.as_bytes()),
        }],
        logical_namespace: Some(LogicalNamespace::parse("orders").unwrap()),
        route: Route::Query,
        request_id: Some("it-1".to_owned()),
    }
}

/// The mock on its own runtime, so dropping it closes every connection it
/// holds, as a resolver process exiting would.
struct Mock {
    runtime: Option<tokio::runtime::Runtime>,
    port: u16,
}

impl Drop for Mock {
    fn drop(&mut self) {
        if let Some(rt) = self.runtime.take() {
            rt.shutdown_background();
        }
    }
}

/// Start the mock on `socket` with its side port on an ephemeral local port.
fn start_mock(socket: &Path) -> Mock {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let guard = rt.enter();
    let uds = bind_socket(socket).unwrap();
    let std_tcp = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    std_tcp.set_nonblocking(true).unwrap();
    let port = std_tcp.local_addr().unwrap().port();
    let tcp = tokio::net::TcpListener::from_std(std_tcp).unwrap();
    rt.spawn(serve(
        MockResolver::default(),
        UnixListenerStream::new(uds),
        TcpListenerStream::new(tcp),
    ));
    drop(guard);
    Mock {
        runtime: Some(rt),
        port,
    }
}

fn client(socket: &Path) -> GrpcResolver {
    GrpcResolver::start(ResolverConfig::new(socket), Arc::new(SystemClock::new())).unwrap()
}

/// Retry until the client gets an answer, for at most `within`.
async fn until_ok(c: &GrpcResolver, within: Duration) -> Duration {
    let start = Instant::now();
    loop {
        if c.resolve(req("acme")).await.is_ok() {
            return start.elapsed();
        }
        assert!(start.elapsed() < within, "the client never recovered");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

fn calls(port: u16) -> String {
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    s.write_all(b"GET /_mock/calls HTTP/1.1\r\nhost: m\r\nconnection: close\r\n\r\n")
        .unwrap();
    let mut out = String::new();
    s.read_to_string(&mut out).unwrap();
    out.rsplit("\r\n\r\n").next().unwrap().to_owned()
}

/// P05-AC3: a resolver that sleeps 200 ms against a 50 ms deadline is
/// unavailable within 60 ms.
#[tokio::test(flavor = "multi_thread")]
async fn p05_ac3_a_slow_resolver_is_unavailable_within_60_ms() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("r.sock");
    let _mock = start_mock(&socket);
    let c = client(&socket);
    // Connect first, so the measured call is the deadline and nothing else.
    until_ok(&c, Duration::from_secs(2)).await;
    let start = Instant::now();
    let err = c.resolve(req("slow-200-acme")).await.unwrap_err();
    let took = start.elapsed();
    assert_eq!(
        err,
        ResolveError::Unavailable(Unavailable::DeadlineExceeded)
    );
    assert!(took < Duration::from_millis(60), "took {took:?}");
    assert!(took >= Duration::from_millis(50), "took {took:?}");
}

/// P05-AC4: with no socket at startup the client starts, calls fail as
/// unavailable, and succeed once the socket appears.
#[tokio::test(flavor = "multi_thread")]
async fn p05_ac4_starts_without_the_socket_and_recovers_when_it_appears() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("r.sock");
    let c = client(&socket);
    for _ in 0..3 {
        let err = c.resolve(req("acme")).await.unwrap_err();
        assert_eq!(err, ResolveError::Unavailable(Unavailable::NotConnected));
    }
    let mock = start_mock(&socket);
    // The backoff is at most a second; recovery must not take much longer.
    until_ok(&c, Duration::from_secs(3)).await;
    assert_eq!(calls(mock.port), "{\"calls\":1}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restarted_resolver_is_reconnected_and_refusals_cross_the_socket() {
    let dir = tempfile::tempdir().unwrap();
    let socket = dir.path().join("r.sock");
    let mock = start_mock(&socket);
    let c = client(&socket);
    until_ok(&c, Duration::from_secs(2)).await;
    assert_eq!(
        c.resolve(req("refuse-acme")).await.unwrap_err(),
        ResolveError::Refused(Refusal::PermissionDenied)
    );
    assert_eq!(
        c.resolve(req("boom-acme")).await.unwrap_err(),
        ResolveError::Unavailable(Unavailable::NotConnected)
    );
    let nokms = c.resolve(req("nokms-acme")).await.unwrap();
    assert!(nokms.grant.kms.is_none());
    assert_eq!(calls(mock.port), "{\"calls\":4}");

    // Stop the resolver, connections and all: calls fail as unavailable.
    drop(mock);
    let err = c.resolve(req("acme")).await.unwrap_err();
    assert!(matches!(err, ResolveError::Unavailable(_)), "{err:?}");
    // A new one on the same path is picked up without restarting the client.
    let mock = start_mock(&socket);
    until_ok(&c, Duration::from_secs(3)).await;
    assert_eq!(calls(mock.port), "{\"calls\":1}");
}
