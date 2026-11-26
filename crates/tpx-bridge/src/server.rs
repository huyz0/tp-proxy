//! Wiring: the spool, the tasks, and the two listeners. Each `serve_*`
//! takes a stream of connections, so the binary passes listener streams
//! and tier 1 tests pass in-memory duplex streams.

use std::convert::Infallible;
use std::io;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bytes::Bytes;
use futures_util::{Stream, StreamExt as _};
use http_body_util::Full;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::{TokioExecutor, TokioIo};
use hyper_util::server::graceful::GracefulShutdown;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::{Notify, mpsc};
use tokio::task::JoinHandle;
use tpx_core::Clock;
use tpx_core::capture::Producer;

use crate::acks::Acks;
use crate::claim::ClaimStore;
use crate::config::Config;
use crate::health::{Health, guarded};
use crate::metrics::Metrics;
use crate::mirror::Mirrors;
use crate::pipeline::{Shared, run_builder, run_join, run_sender};
use crate::room::Room;
use crate::spool::Spool;

/// Events in flight from the receivers to the join, at most.
pub const EVENTS: usize = 4_096;

/// The running pipeline.
#[derive(Debug)]
pub struct Bridge {
    /// The receivers' side.
    pub mirrors: Mirrors,
    /// What the tasks share.
    pub shared: Shared,
    /// The join, builder and sender tasks.
    pub tasks: Vec<JoinHandle<()>>,
    /// Down once any of them has stopped.
    pub health: Health,
}

impl Bridge {
    /// Open the spool and start the tasks.
    ///
    /// # Errors
    ///
    /// The spool cannot be opened.
    pub fn start<P: Producer + 'static>(
        config: &Config,
        producer: Arc<P>,
        claims: ClaimStore,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, String> {
        let spool = Spool::open(&config.spool_dir, config.spool())
            .map_err(|e| format!("spool {}: {e}", config.spool_dir.display()))?;
        let metrics = Arc::new(Metrics::default());
        let spooled = spool.bytes();
        metrics.set("tpx_bridge_spooled_bytes", spooled);
        let shared = Shared {
            clock,
            metrics: Arc::clone(&metrics),
            spool: Arc::new(Mutex::new(spool)),
            gap_alert_threshold: config.gap_alert_threshold,
            appended: Arc::new(Notify::new()),
            acks: Acks::default(),
            room: Room::new(config.spool_max_bytes, admitted_bytes(config), spooled),
        };
        let (events, events_rx) = mpsc::channel(EVENTS);
        let (records, records_rx) = mpsc::channel(crate::pipeline::BATCH * 4);
        let health = Health::default();
        let tasks = vec![
            tokio::spawn(guarded(
                health.guard("join"),
                run_join(
                    events_rx,
                    config.limits(),
                    shared.clone(),
                    records,
                    claims.clone(),
                ),
            )),
            tokio::spawn(guarded(
                health.guard("builder"),
                run_builder(
                    records_rx,
                    shared.clone(),
                    config.inline_cap_bytes,
                    claims.clone(),
                ),
            )),
            tokio::spawn(guarded(
                health.guard("sender"),
                run_sender(producer, shared.clone()),
            )),
        ];
        Ok(Self {
            mirrors: Mirrors {
                events,
                max_body_bytes: config.max_body_bytes,
                inline_cap_bytes: config.inline_cap_bytes,
                claims,
                metrics: Arc::clone(&metrics),
                acks: shared.acks.clone(),
                // The join gives a record up after its timeout; a stream
                // waits a little longer than that for the spool.
                ack_timeout: config.limits().timeout * 2,
                room: shared.room.clone(),
            },
            shared,
            tasks,
            health,
        })
    }

    /// What the admin listener reports.
    #[must_use]
    pub fn admin(&self) -> Admin {
        Admin {
            metrics: Arc::clone(&self.shared.metrics),
            health: self.health.clone(),
            room: self.shared.room.clone(),
        }
    }
}

/// HTTP/2 streams one connection may carry at once: Envoy's default limit
/// on a cluster's requests in flight. Below it, each Envoy worker would
/// open a second connection to the bridge under load (hyper's default is
/// 200), and a stream waiting for it could be overtaken by a later one.
pub const MIRROR_STREAMS: u32 = 1024;

/// How a [`serve_mirrors`] ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Drained {
    /// Every admitted stream had its answer, ack included.
    Complete,
    /// The drain timeout passed with this many connections still open:
    /// their streams' writes may be applied and their captures lost.
    Abandoned(usize),
}

/// Serve capture streams, HTTP/1.1 or HTTP/2, on every connection
/// `incoming` yields, until `stop` resolves. Then drain (P16, H3 of the
/// review): stop accepting, send GOAWAY on every open connection so no new
/// stream is admitted (the filter retries elsewhere or after the restart,
/// before turbopuffer sees the write), and wait up to `drain` for the
/// streams already admitted to finish, ack included.
pub async fn serve_mirrors<S, Io>(
    mut incoming: S,
    mirrors: Mirrors,
    stop: impl Future<Output = ()>,
    drain: Duration,
) -> Drained
where
    S: Stream<Item = io::Result<Io>> + Unpin,
    Io: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let graceful = GracefulShutdown::new();
    let open = Arc::new(AtomicUsize::new(0));
    let mut stop = std::pin::pin!(stop);
    loop {
        let conn = tokio::select! {
            c = incoming.next() => c,
            () = &mut stop => break,
        };
        let Some(conn) = conn else { break };
        let Ok(io) = conn else { continue };
        let mirrors = mirrors.clone();
        let svc = hyper::service::service_fn(move |req: Request<hyper::body::Incoming>| {
            let answer = mirrors.handle(req);
            async move { Ok::<_, Infallible>(answer.await) }
        });
        let mut builder = hyper_util::server::conn::auto::Builder::new(TokioExecutor::new());
        builder.http2().max_concurrent_streams(MIRROR_STREAMS);
        let conn = builder.serve_connection(TokioIo::new(io), svc).into_owned();
        let conn = graceful.watch(conn);
        let open = Arc::clone(&open);
        open.fetch_add(1, Ordering::Relaxed);
        tokio::spawn(async move {
            let _ = conn.await;
            open.fetch_sub(1, Ordering::Relaxed);
        });
    }
    drop(incoming);
    match tokio::time::timeout(drain, graceful.shutdown()).await {
        Ok(()) => Drained::Complete,
        // Those still open when the drain gave up, not when it began.
        Err(_) => Drained::Abandoned(open.load(Ordering::Relaxed)),
    }
}

/// What the bridge may already hold for streams it admitted, and so the
/// spool must keep room for: inline bodies in the join, and the records
/// decided and not yet appended (the records channel and the builder's
/// batch), each at most the inline cap.
fn admitted_bytes(config: &Config) -> u64 {
    let decided = (crate::pipeline::BATCH * 5).saturating_mul(config.inline_cap_bytes);
    u64::try_from(config.max_pending_bytes.saturating_add(decided)).unwrap_or(u64::MAX)
}

/// What `/metrics`, `/live` and `/ready` read.
#[derive(Debug, Clone)]
pub struct Admin {
    /// The counters and gauges.
    pub metrics: Arc<Metrics>,
    /// Whether every pipeline task runs.
    pub health: Health,
    /// Whether the spool takes new streams.
    pub room: Room,
}

/// The admin answer for `path`. `/live` fails once a pipeline task has
/// stopped; `/ready` also fails while the spool is full, when every new
/// capture stream would be refused (P17, H9 of the review).
#[must_use]
pub fn admin_reply(path: &str, admin: &Admin) -> (StatusCode, String) {
    match path {
        "/metrics" => (StatusCode::OK, admin.metrics.render()),
        "/live" | "/ready" if !admin.health.is_up() => {
            (StatusCode::SERVICE_UNAVAILABLE, "pipeline stopped\n".into())
        }
        "/live" => (StatusCode::OK, "live\n".into()),
        "/ready" if !admin.room.has_room() => {
            (StatusCode::SERVICE_UNAVAILABLE, "spool full\n".into())
        }
        "/ready" => (StatusCode::OK, "ready\n".into()),
        _ => (StatusCode::NOT_FOUND, String::new()),
    }
}

/// Serve `/metrics`, `/live` and `/ready`.
pub async fn serve_admin<S, Io>(mut incoming: S, admin: Admin)
where
    S: Stream<Item = io::Result<Io>> + Unpin,
    Io: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    while let Some(conn) = incoming.next().await {
        let Ok(io) = conn else { continue };
        let admin = admin.clone();
        tokio::spawn(async move {
            let svc = hyper::service::service_fn(move |req: Request<hyper::body::Incoming>| {
                let (status, body) = admin_reply(req.uri().path(), &admin);
                let mut r = Response::new(Full::new(Bytes::from(body)));
                *r.status_mut() = status;
                async move { Ok::<_, Infallible>(r) }
            });
            let _ = hyper::server::conn::http1::Builder::new()
                .serve_connection(TokioIo::new(io), svc)
                .await;
        });
    }
}

#[cfg(test)]
#[path = "server_tests.rs"]
mod tests;
