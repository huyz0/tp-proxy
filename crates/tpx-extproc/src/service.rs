//! The tonic `ExternalProcessor` service: one task per gRPC stream, each
//! driving a [`Stream`] over Envoy's messages and the stream's wake.

use std::io;
use std::path::Path;
use std::pin::Pin;
use std::sync::Arc;

use futures_core::Stream as FuturesStream;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::UnixListener;
use tokio::sync::{Notify, mpsc};
use tokio_stream::wrappers::ReceiverStream;
use tonic::transport::server::Connected;
use tonic::{Request, Response, Status, Streaming};
use tpx_core::Resolver;
use tpx_filter::Brain;

use crate::actions::ExtProcActions;
use crate::capture::{Bridge, Captures};
use crate::metrics::Metrics;
use crate::pb::{
    ExternalProcessor, ExternalProcessorServer, ProcessingRequest, ProcessingResponse,
};
use crate::stream::Stream;

/// Answers in flight per stream before the task waits for gRPC to take
/// them. A held body is answered in one burst of at most a few chunks.
const QUEUE: usize = 16;

/// The largest message either side may send. Envoy's buffered response
/// bodies (list, metadata) are capped by its own buffer limit, 1 MiB by
/// default; streamed chunks are far smaller.
pub const MAX_MESSAGE: usize = 16 << 20;

/// The ext_proc service over one brain.
pub struct Service<R> {
    brain: Arc<Brain<R>>,
    metrics: Arc<Metrics>,
    decision_header: bool,
    /// The bridge captured requests stream to, when the config captures.
    bridge: Option<Arc<Bridge>>,
}

impl<R> std::fmt::Debug for Service<R> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Service")
            .field("decision_header", &self.decision_header)
            .finish_non_exhaustive()
    }
}

impl<R: Resolver + Send + Sync + 'static> Service<R> {
    /// A service whose streams share `brain` and count into `metrics`.
    #[must_use]
    pub fn new(brain: Arc<Brain<R>>, metrics: Arc<Metrics>, decision_header: bool) -> Self {
        Self {
            brain,
            metrics,
            decision_header,
            bridge: None,
        }
    }

    /// Stream captured requests to `bridge` (ADR 0037).
    #[must_use]
    pub fn with_bridge(mut self, bridge: Arc<Bridge>) -> Self {
        self.bridge = Some(bridge);
        self
    }

    /// The tonic server for this service.
    #[must_use]
    pub fn into_server(self) -> ExternalProcessorServer<Self> {
        ExternalProcessorServer::new(self)
            .max_decoding_message_size(MAX_MESSAGE)
            .max_encoding_message_size(MAX_MESSAGE)
    }
}

type Answers = Pin<Box<dyn FuturesStream<Item = Result<ProcessingResponse, Status>> + Send>>;

/// Drive one stream until Envoy closes it or a local reply ends it.
async fn run<R: Resolver + 'static>(
    mut stream: Stream<R>,
    wake: Arc<Notify>,
    mut inbound: Streaming<ProcessingRequest>,
    mut captured: mpsc::UnboundedReceiver<(u64, tpx_filter::CaptureEvent)>,
    tx: mpsc::Sender<Result<ProcessingResponse, Status>>,
) {
    let mut out = Vec::with_capacity(4);
    loop {
        tokio::select! {
            biased;
            () = wake.notified() => stream.on_wake(&mut out),
            Some((id, e)) = captured.recv() => stream.on_capture(id, e, &mut out),
            msg = inbound.message() => match msg {
                Ok(Some(m)) => stream.on_message(m, &mut out),
                // Envoy closed or reset the stream: its request is over.
                Ok(None) | Err(_) => break,
            },
        }
        for r in out.drain(..) {
            if tx.send(Ok(r)).await.is_err() {
                stream.complete();
                return;
            }
        }
        if stream.finished() {
            break;
        }
    }
    stream.complete();
}

#[tonic::async_trait]
impl<R: Resolver + Send + Sync + 'static> ExternalProcessor for Service<R> {
    type ProcessStream = Answers;

    async fn process(
        &self,
        request: Request<Streaming<ProcessingRequest>>,
    ) -> Result<Response<Self::ProcessStream>, Status> {
        let wake = Arc::new(Notify::new());
        let mut actions = ExtProcActions::new(Arc::clone(&wake), Arc::clone(&self.metrics));
        let (events, captured) = mpsc::unbounded_channel();
        actions.captures = self
            .bridge
            .as_ref()
            .map(|b| Captures::new(Arc::clone(b), events));
        let stream = Stream::new(self.brain.filter(), actions, self.decision_header);
        let (tx, rx) = mpsc::channel(QUEUE);
        tokio::spawn(run(stream, wake, request.into_inner(), captured, tx));
        Ok(Response::new(Box::pin(ReceiverStream::new(rx))))
    }
}

/// Bind the service's Unix socket, replacing a stale socket file left by
/// an earlier run, and give it `mode`: Envoy connects as its own user
/// (uid 101 in the stock image), which the process umask would shut out.
///
/// # Errors
///
/// The directory is missing, or the path cannot be bound or chmod-ed.
pub fn bind_socket(path: &Path, mode: u32) -> io::Result<UnixListener> {
    use std::os::unix::fs::PermissionsExt as _;
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let listener = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))?;
    Ok(listener)
}

/// Serve `service` on every connection `incoming` yields (the binary's
/// Unix listener; tier 1 tests pass in-memory streams) until `shutdown`
/// completes.
///
/// # Errors
///
/// When the gRPC server fails.
pub async fn serve<R, G, Io, F>(service: Service<R>, incoming: G, shutdown: F) -> io::Result<()>
where
    R: Resolver + Send + Sync + 'static,
    G: FuturesStream<Item = io::Result<Io>> + Send + 'static,
    Io: AsyncRead + AsyncWrite + Connected + Unpin + Send + 'static,
    Io::ConnectInfo: Clone + Send + Sync + 'static,
    F: Future<Output = ()> + Send,
{
    tonic::transport::Server::builder()
        .add_service(service.into_server())
        .serve_with_incoming_shutdown(incoming, shutdown)
        .await
        .map_err(io::Error::other)
}

/// Runs the brain's tasks on the current runtime.
#[derive(Debug)]
pub struct TokioSpawner(pub tokio::runtime::Handle);

impl tpx_filter::Spawn for TokioSpawner {
    fn spawn(&self, task: tpx_filter::Task) {
        drop(self.0.spawn(task));
    }

    fn wake_after(&self, delay: std::time::Duration, resume: Box<dyn tpx_filter::Resume>) {
        drop(self.0.spawn(async move {
            tokio::time::sleep(delay).await;
            resume.resume();
        }));
    }
}

#[cfg(test)]
#[path = "service_tests.rs"]
mod tests;
