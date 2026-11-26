//! The ext_proc backend: the same filter brain behind Envoy's External
//! Processing filter, for deployments that want crash isolation or an
//! independent deploy (ADR 0001).
//!
//! Envoy opens one gRPC stream per HTTP request and sends it the phases its
//! processing mode asks for. [`Stream`] drives one [`tpx_filter::Filter`]
//! over those messages through [`ExtProcActions`], an `EnvoyActions` that
//! records what the brain asks for and turns it into the matching
//! `ProcessingResponse`. [`Service`] is the tonic service that runs one
//! `Stream` per gRPC stream, and the binary serves it on a Unix socket.
//! See `docs/specs/P11-extproc-backend/`.
//!
//! What differs from the module, and why, is in ADR 0026: the credential
//! leaves as a header that Envoy's `set_filter_state` filter turns into the
//! same `tpx.credential` filter state, a miss awaits its resolve inside the
//! stream's task, and the body and response phases are asked for per
//! request with a mode override.

mod actions;
pub mod capture;
pub mod config;
mod messages;
pub mod metrics;
mod service;
mod stream;

pub use actions::{CREDENTIAL_HEADER, ExtProcActions};
pub use messages::{allowed_modes, mode_for, prefers_async};
pub use service::{MAX_MESSAGE, Service, TokioSpawner, bind_socket, serve};
pub use stream::Stream;

/// The generated ext_proc types this crate speaks, re-exported for tests.
pub mod pb {
    pub use envoy_types::pb::envoy::config::core::v3::{
        HeaderMap, HeaderValue, HeaderValueOption, header_value_option::HeaderAppendAction,
    };
    pub use envoy_types::pb::envoy::extensions::filters::http::ext_proc::v3::{
        ProcessingMode,
        processing_mode::{BodySendMode, HeaderSendMode},
    };
    pub use envoy_types::pb::envoy::service::ext_proc::v3::{
        BodyMutation, BodyResponse, CommonResponse, HeaderMutation, HeadersResponse, HttpBody,
        HttpHeaders, HttpTrailers, ImmediateResponse, ProcessingRequest, ProcessingResponse,
        TrailersResponse, body_mutation,
        external_processor_client::ExternalProcessorClient,
        external_processor_server::{ExternalProcessor, ExternalProcessorServer},
        processing_request, processing_response,
    };
    pub use envoy_types::pb::google::protobuf::Duration;
}

use std::sync::Arc;

use tpx_cache::{Cache, CacheConfig};
use tpx_core::{Clock, SystemClock};
use tpx_filter::{Brain, FilterConfig};
use tpx_resolver::{GrpcResolver, ResolverConfig};

/// The service for `config`, and the renderer for its metrics side port:
/// the resolver client, the cache and the brain. Must run inside a Tokio
/// runtime with its time and I/O drivers on.
///
/// # Errors
///
/// A credential file that cannot be read, or a resolver config the client
/// refuses.
pub fn start(
    config: &FilterConfig,
) -> Result<
    (
        Service<GrpcResolver>,
        impl Fn() -> String + Clone + Send + Sync + 'static,
    ),
    String,
> {
    let credentials = config::read_credentials(config)?;
    let clock: Arc<dyn Clock> = Arc::new(SystemClock::new());
    let mut rc = ResolverConfig::new(config.resolver_socket.as_str());
    rc.deadline = config.resolver_deadline();
    let resolver = GrpcResolver::start(rc, Arc::clone(&clock)).map_err(|e| e.to_string())?;
    let cache = Cache::new(
        CacheConfig {
            capacity: config.cache_capacity,
            ttl_cap: config.cache_ttl_cap(),
        },
        Arc::clone(&clock),
    );
    // Push invalidation (ADR 0006): drop a revoked grant at once, not at
    // its TTL. A resolver that does not offer it ends the watch quietly.
    let watched = cache.clone();
    drop(resolver.watch_invalidations(move |tenant, ns| {
        let _ = watched.invalidate(tenant, ns);
    }));
    // The runtime moves a stream between threads: one capture budget for
    // the process (ADR 0037).
    let brain = Brain::new_shared_budget(
        cache,
        Arc::new(resolver),
        Arc::new(TokioSpawner(tokio::runtime::Handle::current())),
        clock,
        config.settings(credentials),
    );
    let metrics = Arc::new(metrics::Metrics::default());
    let render = {
        let (m, b) = (Arc::clone(&metrics), Arc::clone(&brain));
        move || {
            let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
            m.render(&b.cache().stats()) + &metrics::render_memory(&status)
        }
    };
    Ok((Service::new(brain, metrics, config.decision_header), render))
}

/// Completes on SIGTERM or Ctrl-C.
pub async fn shutdown_signal() {
    let term = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut s) => {
                s.recv().await;
            }
            Err(_) => std::future::pending().await,
        }
    };
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        () = term => {}
    }
}
