//! Prefix-driven mock resolver over a Unix socket.
//!
//! It answers `tpx.resolver.v1` from [`tpx_testkit::resolver::prefix_plan`],
//! the same table `FakeResolver` uses, and counts every `Resolve` call. The
//! count is served as JSON on a side port so Docker tests can assert
//! singleflight and caching:
//!
//! - `GET /_mock/calls` answers `{"calls":N}`;
//! - `DELETE /_mock/calls` sets it back to zero;
//! - `POST /_mock/invalidate/{tenant}[/{namespace}]` pushes an
//!   `Invalidation` to every open `WatchInvalidations` stream.

use std::convert::Infallible;
use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use bytes::Bytes;
use http_body_util::Full;
use hyper::{Method, Response as HttpResponse, StatusCode};
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::UnixListener;
use tokio_stream::{Stream, StreamExt};
use tonic::transport::server::Connected;
use tonic::{Request, Response, Status};
use tpx_core::{ResolveError, Unavailable};
use tpx_resolver::proto::tenant_resolver_server::{TenantResolver, TenantResolverServer};
use tpx_resolver::{decode_request, encode_response, proto};
use tpx_testkit::resolver::prefix_plan;

/// Where the mock listens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// The resolver's Unix socket. A stale file there is replaced.
    pub socket: PathBuf,
    /// The side port for `/_mock/calls`.
    pub calls_addr: SocketAddr,
}

/// The defaults, as the compose stack mounts them.
pub const DEFAULT_SOCKET: &str = "/run/tpx/resolver.sock";
/// See [`DEFAULT_SOCKET`].
pub const DEFAULT_CALLS_ADDR: &str = "0.0.0.0:9901";

/// The usage line printed on a bad argument.
pub const USAGE: &str = "usage: tpx-mock-resolver [--socket PATH] [--calls-addr HOST:PORT]";

impl Config {
    /// Parse `--socket PATH` and `--calls-addr HOST:PORT`, each optional.
    ///
    /// # Errors
    ///
    /// A message naming the bad argument.
    pub fn from_args<I: IntoIterator<Item = String>>(args: I) -> Result<Self, String> {
        let mut socket = PathBuf::from(DEFAULT_SOCKET);
        let mut calls = DEFAULT_CALLS_ADDR.to_owned();
        let mut it = args.into_iter();
        while let Some(flag) = it.next() {
            let value = it.next().ok_or_else(|| format!("{flag} needs a value"))?;
            match flag.as_str() {
                "--socket" => socket = PathBuf::from(value),
                "--calls-addr" => calls = value,
                other => return Err(format!("unknown argument {other}")),
            }
        }
        let calls_addr = calls
            .parse()
            .map_err(|_| format!("--calls-addr {calls} is not HOST:PORT"))?;
        Ok(Self { socket, calls_addr })
    }
}

/// The gRPC service. Clones share the counter and the watchers.
#[derive(Debug, Clone)]
pub struct MockResolver {
    calls: Arc<AtomicU64>,
    pushes: tokio::sync::broadcast::Sender<proto::Invalidation>,
}

impl Default for MockResolver {
    fn default() -> Self {
        Self {
            calls: Arc::default(),
            pushes: tokio::sync::broadcast::channel(64).0,
        }
    }
}

impl MockResolver {
    /// Push an invalidation to every open watch; returns how many got it.
    #[must_use = "the count says whether anyone watches"]
    pub fn invalidate(&self, tenant: &str, namespace: &str) -> usize {
        self.pushes
            .send(proto::Invalidation {
                tenant_id: tenant.to_owned(),
                logical_namespace: namespace.to_owned(),
            })
            .unwrap_or(0)
    }

    /// `Resolve` calls answered since start or the last reset.
    #[must_use]
    pub fn calls(&self) -> u64 {
        self.calls.load(Ordering::Relaxed)
    }
}

/// The status a resolver sends for each error, the inverse of
/// `tpx_resolver::map_status`.
#[must_use]
pub fn status_for(e: ResolveError) -> Status {
    use tpx_core::Refusal;
    match e {
        ResolveError::Refused(Refusal::Unauthenticated) => {
            Status::unauthenticated("mock: no tenant")
        }
        ResolveError::Refused(Refusal::PermissionDenied) => {
            Status::permission_denied("mock: refuse-")
        }
        ResolveError::Refused(Refusal::NotFound) => Status::not_found("mock: not found"),
        ResolveError::Refused(Refusal::InvalidArgument) => {
            Status::invalid_argument("mock: unusable tenant")
        }
        ResolveError::Unavailable(Unavailable::DeadlineExceeded) => {
            Status::deadline_exceeded("mock: deadline")
        }
        ResolveError::Unavailable(_) | ResolveError::InvalidGrant(_) => {
            Status::unavailable("mock: boom-")
        }
    }
}

#[tonic::async_trait]
impl TenantResolver for MockResolver {
    async fn resolve(
        &self,
        req: Request<proto::ResolveRequest>,
    ) -> Result<Response<proto::ResolveResponse>, Status> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        let req = decode_request(req.into_inner())
            .map_err(|e| Status::invalid_argument(format!("mock: {e}")))?;
        let plan = prefix_plan(&req);
        if !plan.delay.is_zero() {
            tokio::time::sleep(plan.delay).await;
        }
        match plan.outcome {
            Ok(resolved) => Ok(Response::new(encode_response(&resolved))),
            Err(e) => Err(status_for(e)),
        }
    }

    type WatchInvalidationsStream =
        std::pin::Pin<Box<dyn Stream<Item = Result<proto::Invalidation, Status>> + Send + 'static>>;

    async fn watch_invalidations(
        &self,
        _: Request<proto::WatchRequest>,
    ) -> Result<Response<Self::WatchInvalidationsStream>, Status> {
        // A watcher that falls behind skips what it missed.
        let pushes = tokio_stream::wrappers::BroadcastStream::new(self.pushes.subscribe())
            .filter_map(Result::ok)
            .map(Ok);
        Ok(Response::new(Box::pin(pushes)))
    }
}

/// The side port's answer to one request: status and JSON body.
#[must_use]
pub fn calls_reply(method: &Method, path: &str, mock: &MockResolver) -> (StatusCode, String) {
    match (method, path) {
        (&Method::GET, "/_mock/calls") => {
            (StatusCode::OK, format!("{{\"calls\":{}}}", mock.calls()))
        }
        (&Method::DELETE, "/_mock/calls") => {
            mock.calls.store(0, Ordering::Relaxed);
            (StatusCode::OK, "{\"calls\":0}".to_owned())
        }
        (&Method::POST, p) if p.starts_with("/_mock/invalidate/") => {
            let rest = &p["/_mock/invalidate/".len()..];
            let (tenant, ns) = rest.split_once('/').unwrap_or((rest, ""));
            let n = mock.invalidate(tenant, ns);
            (StatusCode::OK, format!("{{\"watchers\":{n}}}"))
        }
        _ => (
            StatusCode::NOT_FOUND,
            "{\"error\":\"not found\"}".to_owned(),
        ),
    }
}

/// Bind the resolver's Unix socket, replacing a stale socket file, open to
/// every user: Envoy connects as its own (uid 101 in the stock image).
///
/// # Errors
///
/// If the old file cannot be removed, or the socket cannot be bound or
/// chmod-ed.
pub fn bind_socket(path: &Path) -> io::Result<UnixListener> {
    use std::os::unix::fs::PermissionsExt as _;
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o666))?;
    Ok(listener)
}

/// Serve the resolver on the `grpc` connections and the counter on the
/// `calls` connections, until the gRPC side ends or fails. The binary passes
/// listener streams; tier 1 tests pass in-memory duplex streams.
///
/// # Errors
///
/// If the gRPC server fails.
pub async fn serve<G, GIo, C, CIo>(mock: MockResolver, grpc: G, calls: C) -> io::Result<()>
where
    G: Stream<Item = io::Result<GIo>> + Send + 'static,
    GIo: AsyncRead + AsyncWrite + Connected + Unpin + Send + 'static,
    GIo::ConnectInfo: Clone + Send + Sync + 'static,
    C: Stream<Item = io::Result<CIo>> + Send + Unpin + 'static,
    CIo: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let side = tokio::spawn(serve_calls(mock.clone(), calls));
    let grpc = tonic::transport::Server::builder()
        .add_service(TenantResolverServer::new(mock))
        .serve_with_incoming(grpc)
        .await;
    side.abort();
    grpc.map_err(io::Error::other)
}

async fn serve_calls<C, CIo>(mock: MockResolver, mut calls: C)
where
    C: Stream<Item = io::Result<CIo>> + Unpin,
    CIo: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    while let Some(conn) = calls.next().await {
        let Ok(io) = conn else { continue };
        let mock = mock.clone();
        tokio::spawn(async move {
            let svc = hyper::service::service_fn(move |req: hyper::Request<_>| {
                let (status, body) = calls_reply(req.method(), req.uri().path(), &mock);
                let mut resp = HttpResponse::new(Full::new(Bytes::from(body)));
                *resp.status_mut() = status;
                resp.headers_mut().insert(
                    hyper::header::CONTENT_TYPE,
                    hyper::header::HeaderValue::from_static("application/json"),
                );
                async move { Ok::<_, Infallible>(resp) }
            });
            // A client that hangs up mid-request is its own problem.
            let _ = hyper::server::conn::http1::Builder::new()
                .serve_connection(TokioIo::new(io), svc)
                .await;
        });
    }
}

#[cfg(test)]
mod tests;
