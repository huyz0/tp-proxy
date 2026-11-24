//! The accept loop. axum's own `serve` cannot drop a connection without an
//! answer, which `reset-*` namespaces need, so each connection runs on hyper
//! directly and a [`ResetConnection`] response becomes a connection error.
//!
//! Covered by the Docker tier (`cargo xtask e2e mocks`), not tier 1: it binds
//! a socket.

use std::convert::Infallible;
use std::sync::Arc;

use axum::Router;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::service_fn;
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;
use tower::ServiceExt;

use crate::app::{Mock, ResetConnection};

/// The error that makes hyper close a connection without a response.
#[derive(Debug)]
struct Reset;

impl std::fmt::Display for Reset {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("reset injected")
    }
}

impl std::error::Error for Reset {}

/// Serve `mock` on `listener` until `shutdown` resolves.
///
/// # Errors
///
/// Accepting a connection failed.
pub async fn serve(
    listener: TcpListener,
    mock: Arc<Mock>,
    shutdown: impl Future<Output = ()>,
) -> std::io::Result<()> {
    let router: Router = mock.router();
    tokio::pin!(shutdown);
    loop {
        let (stream, _) = tokio::select! {
            accepted = listener.accept() => accepted?,
            () = &mut shutdown => return Ok(()),
        };
        let _ = stream.set_nodelay(true);
        let router = router.clone();
        tokio::spawn(async move {
            let service = service_fn(move |req: hyper::Request<Incoming>| {
                let router = router.clone();
                async move {
                    let Ok::<_, Infallible>(resp) =
                        router.oneshot(req.map(axum::body::Body::new)).await;
                    if resp.extensions().get::<ResetConnection>().is_some() {
                        return Err(Reset);
                    }
                    Ok(resp)
                }
            });
            let _ = http1::Builder::new()
                .keep_alive(true)
                .serve_connection(TokioIo::new(stream), service)
                .await;
        });
    }
}
