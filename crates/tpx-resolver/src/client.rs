//! [`GrpcResolver`]: the `Resolver` the module uses, a tonic client over a
//! Unix socket.
//!
//! One HTTP/2 channel is shared by every call. The channel is lazy: starting
//! never touches the socket, so the proxy starts with the resolver down, and
//! calls fail as unavailable until it is up. tonic reconnects a dropped
//! connection on the next call; [`Backoff`] spaces the attempts, so a resolver
//! that is down costs a request no syscall while the backoff runs, only an
//! immediate `Unavailable`.

use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::Duration;

use hyper_util::rt::TokioIo;
use tonic::transport::{Channel, Endpoint, Uri};
use tpx_core::{Clock, ResolveError, ResolveRequest, Resolved, Resolver, Unavailable};

use crate::proto::tenant_resolver_client::TenantResolverClient;
use crate::{decode_response, encode_request, map_status};

/// The per-call deadline when config names none (the plan's default).
pub const DEFAULT_DEADLINE: Duration = Duration::from_millis(50);

/// The first reconnect delay after a failed connect.
pub const DEFAULT_BACKOFF_INITIAL: Duration = Duration::from_millis(10);

/// The longest reconnect delay.
pub const DEFAULT_BACKOFF_MAX: Duration = Duration::from_secs(1);

/// How to reach the resolver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolverConfig {
    /// The resolver's Unix socket.
    pub socket: PathBuf,
    /// The whole budget for one call, connect included. Sent to the resolver
    /// as `grpc-timeout` too.
    pub deadline: Duration,
    /// The delay after the first failed connect; it doubles per failure.
    pub backoff_initial: Duration,
    /// The cap on the reconnect delay.
    pub backoff_max: Duration,
}

impl ResolverConfig {
    /// The defaults for `socket`.
    #[must_use]
    pub fn new(socket: impl Into<PathBuf>) -> Self {
        Self {
            socket: socket.into(),
            deadline: DEFAULT_DEADLINE,
            backoff_initial: DEFAULT_BACKOFF_INITIAL,
            backoff_max: DEFAULT_BACKOFF_MAX,
        }
    }
}

/// Why the client could not start. The resolver being down is not one of
/// these: that is a per-call `Unavailable`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum StartError {
    /// Called outside a Tokio runtime, which the channel's worker needs.
    #[error("the resolver client must start inside a Tokio runtime")]
    NoRuntime,
}

/// The resolver sidecar client. Cheap to clone; clones share the channel.
#[derive(Debug, Clone)]
pub struct GrpcResolver {
    client: TenantResolverClient<Channel>,
    deadline: Duration,
}

impl GrpcResolver {
    /// A client for the resolver at `config.socket`. Never connects here.
    ///
    /// # Errors
    ///
    /// [`StartError::NoRuntime`] outside a Tokio runtime.
    pub fn start(config: ResolverConfig, clock: Arc<dyn Clock>) -> Result<Self, StartError> {
        let socket = Arc::new(config.socket);
        let backoff = Arc::new(Backoff::new(
            clock,
            config.backoff_initial,
            config.backoff_max,
        ));
        let connector = tower::service_fn(move |_: Uri| {
            let socket = Arc::clone(&socket);
            let backoff = Arc::clone(&backoff);
            async move {
                backoff.admit()?;
                match tokio::net::UnixStream::connect(&*socket).await {
                    Ok(s) => {
                        backoff.succeeded();
                        Ok(TokioIo::new(s))
                    }
                    Err(e) => {
                        backoff.failed();
                        Err(e)
                    }
                }
            }
        });
        Self::with_connector(connector, config.deadline)
    }

    /// A client over any connector; tier 1 tests pass an in-memory duplex.
    pub(crate) fn with_connector<C>(connector: C, deadline: Duration) -> Result<Self, StartError>
    where
        C: tower::Service<Uri, Error = io::Error> + Send + 'static,
        C::Response: hyper::rt::Read + hyper::rt::Write + Send + Unpin,
        C::Future: Send,
    {
        tokio::runtime::Handle::try_current().map_err(|_| StartError::NoRuntime)?;
        // The authority is never resolved: the connector ignores the URI.
        let channel =
            Endpoint::from_static("http://tpx-resolver").connect_with_connector_lazy(connector);
        Ok(Self {
            client: TenantResolverClient::new(channel),
            deadline,
        })
    }
}

impl Resolver for GrpcResolver {
    async fn resolve(&self, req: ResolveRequest) -> Result<Resolved, ResolveError> {
        let route = req.route;
        let mut request = tonic::Request::new(encode_request(req));
        request.set_timeout(self.deadline);
        let mut client = self.client.clone();
        match tokio::time::timeout(self.deadline, client.resolve(request)).await {
            Err(_elapsed) => Err(ResolveError::Unavailable(Unavailable::DeadlineExceeded)),
            Ok(Err(status)) => Err(status_error(&status)),
            Ok(Ok(resp)) => decode_response(resp.into_inner(), route),
        }
    }
}

/// tonic enforces the `grpc-timeout` it sends and fails the call with
/// `CANCELLED` and the text of its `TimeoutExpired`, keeping no source. That is
/// our deadline, not a cancellation. `a_slow_resolver_is_cut_off_at_the_deadline`
/// fails if a tonic upgrade changes the text.
fn status_error(status: &tonic::Status) -> ResolveError {
    let expired = tonic::TimeoutExpired(()).to_string();
    if status.code() == tonic::Code::Cancelled && status.message() == expired {
        ResolveError::Unavailable(Unavailable::DeadlineExceeded)
    } else {
        map_status(status.code())
    }
}

/// Exponential backoff between connect attempts, on the injected clock.
///
/// Lock-free: two calls racing past `admit` both try to connect, which is
/// harmless, and the last outcome wins.
pub(crate) struct Backoff {
    clock: Arc<dyn Clock>,
    initial: Duration,
    max: Duration,
    failures: AtomicU32,
    /// Monotonic nanos before which no attempt is made.
    not_before: AtomicU64,
}

impl std::fmt::Debug for Backoff {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Backoff")
            .field("failures", &self.failures.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

impl Backoff {
    pub(crate) fn new(clock: Arc<dyn Clock>, initial: Duration, max: Duration) -> Self {
        Self {
            clock,
            initial,
            max,
            failures: AtomicU32::new(0),
            not_before: AtomicU64::new(0),
        }
    }

    /// `Ok` if a connect may be attempted now.
    pub(crate) fn admit(&self) -> io::Result<()> {
        if self.clock.now().as_nanos() < self.not_before.load(Ordering::Relaxed) {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionRefused,
                "resolver connect is backing off",
            ));
        }
        Ok(())
    }

    pub(crate) fn failed(&self) {
        let n = self.failures.fetch_add(1, Ordering::Relaxed);
        let delay = self
            .initial
            .checked_mul(1 << n.min(20))
            .map_or(self.max, |d| d.min(self.max));
        let until = self.clock.now().saturating_add(delay).as_nanos();
        self.not_before.store(until, Ordering::Relaxed);
    }

    pub(crate) fn succeeded(&self) {
        self.failures.store(0, Ordering::Relaxed);
        self.not_before.store(0, Ordering::Relaxed);
    }
}

#[cfg(test)]
#[path = "client_tests.rs"]
mod tests;
