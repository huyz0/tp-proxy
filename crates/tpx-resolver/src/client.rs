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
use tpx_core::{
    Clock, LogicalNamespace, ResolveError, ResolveRequest, Resolved, Resolver, TenantId,
    Unavailable,
};

use crate::proto::tenant_resolver_client::TenantResolverClient;
use crate::{decode_invalidation, decode_response, encode_request, map_status, proto};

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
    /// A zero deadline or backoff, or a backoff cap below its start. A zero
    /// deadline fails every call; a zero backoff dials on every miss.
    #[error(
        "resolver config: deadline and backoff must be non-zero, and the cap at least the start"
    )]
    InvalidConfig,
}

/// HTTP/2 pings on the resolver connection, so a peer that died without
/// closing the socket is noticed and re-dialled.
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(10);
/// How long a ping may go unanswered before the connection is dropped.
const KEEPALIVE_TIMEOUT: Duration = Duration::from_secs(2);

/// The first wait before the invalidation watch asks again, after its
/// stream failed or ended.
pub const WATCH_RETRY_INITIAL: Duration = Duration::from_millis(100);

/// The longest wait between invalidation watch attempts.
pub const WATCH_RETRY_MAX: Duration = Duration::from_secs(10);

/// Why the invalidation watch stopped. It stops only when the resolver
/// does not offer it; a stream that fails or ends is asked for again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WatchEnd {
    /// The resolver answered `UNIMPLEMENTED`: grants expire by TTL only.
    Unimplemented,
}

/// The resolver sidecar client. Cheap to clone; clones share the channel.
#[derive(Debug, Clone)]
pub struct GrpcResolver {
    client: TenantResolverClient<Channel>,
    deadline: Duration,
    /// The runtime `start` ran on. Every call runs there, so a caller on
    /// another executor (or none) cannot hit tonic's or Tokio's timers
    /// outside a runtime and panic inside Envoy.
    runtime: tokio::runtime::Handle,
}

impl GrpcResolver {
    /// A client for the resolver at `config.socket`. Never connects here.
    /// Call it on the runtime the calls should run on; that runtime needs
    /// its time driver enabled.
    ///
    /// # Errors
    ///
    /// [`StartError::NoRuntime`] outside a Tokio runtime, and
    /// [`StartError::InvalidConfig`] for a zero deadline or backoff.
    pub fn start(config: ResolverConfig, clock: Arc<dyn Clock>) -> Result<Self, StartError> {
        let backoff = Arc::new(Backoff::new(
            clock,
            config.backoff_initial,
            config.backoff_max,
        ));
        Self::start_with_backoff(config, backoff)
    }

    /// [`GrpcResolver::start`] with a backoff the caller can inspect.
    pub(crate) fn start_with_backoff(
        config: ResolverConfig,
        backoff: Arc<Backoff>,
    ) -> Result<Self, StartError> {
        if config.backoff_initial.is_zero() || config.backoff_max < config.backoff_initial {
            return Err(StartError::InvalidConfig);
        }
        let socket = Arc::new(config.socket);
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
        if deadline.is_zero() {
            return Err(StartError::InvalidConfig);
        }
        let runtime = tokio::runtime::Handle::try_current().map_err(|_| StartError::NoRuntime)?;
        // The authority is never resolved: the connector ignores the URI.
        let channel = Endpoint::from_static("http://tpx-resolver")
            .http2_keep_alive_interval(KEEPALIVE_INTERVAL)
            .keep_alive_timeout(KEEPALIVE_TIMEOUT)
            .connect_with_connector_lazy(connector);
        Ok(Self {
            client: TenantResolverClient::new(channel),
            deadline,
            runtime,
        })
    }
}

impl GrpcResolver {
    /// Follow the resolver's `WatchInvalidations` stream on the client's
    /// runtime, calling `on` with each tenant, and namespace or `None` for
    /// all of the tenant's, that it names. A stream that fails or ends is
    /// asked for again, after a wait that doubles from
    /// [`WATCH_RETRY_INITIAL`] to [`WATCH_RETRY_MAX`] and starts over once
    /// a stream carries a message. An invalidation sent while no stream is open is
    /// not seen; grants still expire by their TTL. A message with an
    /// invalid tenant or namespace is skipped.
    pub fn watch_invalidations<F>(&self, on: F) -> tokio::task::JoinHandle<WatchEnd>
    where
        F: Fn(&TenantId, Option<&LogicalNamespace>) + Send + 'static,
    {
        let client = self.client.clone();
        self.runtime.spawn(watch(client, on))
    }
}

async fn watch<F>(mut client: TenantResolverClient<Channel>, on: F) -> WatchEnd
where
    F: Fn(&TenantId, Option<&LogicalNamespace>),
{
    let mut wait = WATCH_RETRY_INITIAL;
    loop {
        match client
            .watch_invalidations(tonic::Request::new(proto::WatchRequest {}))
            .await
        {
            Err(s) if s.code() == tonic::Code::Unimplemented => return WatchEnd::Unimplemented,
            Err(_) => {}
            Ok(stream) => {
                let mut stream = stream.into_inner();
                while let Ok(Some(msg)) = stream.message().await {
                    // A stream that carried something was healthy: start
                    // the waits over. One that ends at once keeps backing
                    // off, so a resolver that closes every watch is not
                    // asked ten times a second.
                    wait = WATCH_RETRY_INITIAL;
                    if let Some((tenant, ns)) = decode_invalidation(msg) {
                        on(&tenant, ns.as_ref());
                    }
                }
            }
        }
        tokio::time::sleep(wait).await;
        wait = (wait * 2).min(WATCH_RETRY_MAX);
    }
}

impl Resolver for GrpcResolver {
    async fn resolve(&self, req: ResolveRequest) -> Result<Resolved, ResolveError> {
        let route = req.route;
        let deadline = self.deadline;
        let mut client = self.client.clone();
        // A spawn costs about a microsecond on a path that already pays a
        // resolver round trip, and buys a call that is safe from any caller.
        let call = self.runtime.spawn(async move {
            let mut request = tonic::Request::new(encode_request(req));
            request.set_timeout(deadline);
            tokio::time::timeout(deadline, client.resolve(request)).await
        });
        match call.await {
            // The runtime is shutting down: as good as no resolver.
            Err(_join) => Err(ResolveError::Unavailable(Unavailable::NotConnected)),
            Ok(Err(_elapsed)) => Err(ResolveError::Unavailable(Unavailable::DeadlineExceeded)),
            Ok(Ok(Err(status))) => Err(status_error(&status)),
            Ok(Ok(Ok(resp))) => decode_response(resp.into_inner(), route),
        }
    }
}

/// The text of tonic's `TimeoutExpired`; `timeout_text_matches_tonic` fails if
/// a tonic upgrade changes it.
const TIMEOUT_EXPIRED: &str = "Timeout expired";

/// tonic enforces the `grpc-timeout` it sends and fails the call with
/// `CANCELLED` and [`TIMEOUT_EXPIRED`], keeping no source. That is our
/// deadline, not a cancellation.
fn status_error(status: &tonic::Status) -> ResolveError {
    if status.code() == tonic::Code::Cancelled && status.message() == TIMEOUT_EXPIRED {
        ResolveError::Unavailable(Unavailable::DeadlineExceeded)
    } else {
        map_status(status.code())
    }
}

/// Exponential backoff between connect attempts, on the injected clock.
///
/// Lock-free: two calls racing past `admit` both try to connect, which is
/// harmless, and the last outcome wins. A connect that succeeds resets it even
/// if the HTTP/2 handshake then fails; a Unix socket peer that accepts and
/// then breaks the handshake is not a case worth more machinery.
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

    #[cfg(test)]
    pub(crate) fn failures(&self) -> u32 {
        self.failures.load(Ordering::Relaxed)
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
