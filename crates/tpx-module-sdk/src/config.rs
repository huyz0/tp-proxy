//! The filter config factory and the per-stream filter.

use std::collections::HashMap;
use std::sync::Arc;

use envoy_proxy_dynamic_modules_rust_sdk::{
    EnvoyHttpFilter, EnvoyHttpFilterConfig, HttpFilter, HttpFilterConfig, abi, envoy_log_error,
};
use tpx_cache::{Cache, CacheConfig};
use tpx_core::{Clock, SecretString, SystemClock};
use tpx_filter::{BodyStatus, Brain, Filter, FilterConfig, HeadersStatus, Spawn, Task};
use tpx_resolver::{GrpcResolver, ResolverConfig};

use crate::actions::{Actions, EVENT_RESOLVED};
use crate::metrics::Metrics;

type ReqHeaders = abi::envoy_dynamic_module_type_on_http_filter_request_headers_status;
type ReqBody = abi::envoy_dynamic_module_type_on_http_filter_request_body_status;
type RespHeaders = abi::envoy_dynamic_module_type_on_http_filter_response_headers_status;
type RespBody = abi::envoy_dynamic_module_type_on_http_filter_response_body_status;
type ReqTrailers = abi::envoy_dynamic_module_type_on_http_filter_request_trailers_status;
type RespTrailers = abi::envoy_dynamic_module_type_on_http_filter_response_trailers_status;

/// Runs the brain's tasks on the filter config's runtime, never on an
/// Envoy worker.
#[derive(Debug)]
pub struct RuntimeSpawner(tokio::runtime::Handle);

impl Spawn for RuntimeSpawner {
    fn spawn(&self, task: Task) {
        drop(self.0.spawn(task));
    }

    fn wake_after(&self, delay: std::time::Duration, resume: Box<dyn tpx_filter::Resume>) {
        drop(self.0.spawn(async move {
            tokio::time::sleep(delay).await;
            resume.resume();
        }));
    }
}

struct Shared {
    brain: Arc<Brain<GrpcResolver>>,
    metrics: Metrics,
    clock: Arc<dyn Clock>,
    // Taken in `Drop`, after everything that spawns onto it. The last
    // `Arc<Shared>` can go on a worker thread (a stream outliving a config
    // reload), so the runtime shuts down in the background rather than
    // waiting for its threads there.
    runtime: Option<tokio::runtime::Runtime>,
}

impl Drop for Shared {
    fn drop(&mut self) {
        if let Some(rt) = self.runtime.take() {
            rt.shutdown_background();
        }
    }
}

struct TpxConfig {
    shared: Arc<Shared>,
}

/// Read each `secret_ref`'s key file. The error names the ref, never the
/// contents.
fn read_credentials(config: &FilterConfig) -> Result<HashMap<String, SecretString>, String> {
    let mut keys = HashMap::with_capacity(config.credential_files.len());
    for (name, path) in &config.credential_files {
        let bytes = std::fs::read(path)
            .map_err(|e| format!("credential_files[{name}]: cannot read {path}: {e}"))?;
        let key = SecretString::from_utf8(bytes)
            .map_err(|_| format!("credential_files[{name}]: not UTF-8"))?;
        // A mounted secret often ends in a newline.
        let key = SecretString::from(key.expose().trim().to_owned());
        if key.is_empty() {
            return Err(format!("credential_files[{name}]: empty"));
        }
        keys.insert(name.clone(), key);
    }
    Ok(keys)
}

fn build<EC: EnvoyHttpFilterConfig>(envoy: &mut EC, raw: &[u8]) -> Result<TpxConfig, String> {
    let config = FilterConfig::parse(raw).map_err(|e| e.to_string())?;
    let credentials = read_credentials(&config)?;
    let metrics = Metrics::define(envoy).ok_or("cannot define the module's metrics")?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(config.runtime_threads)
        .thread_name("tpx-rt")
        .enable_all()
        .build()
        .map_err(|e| format!("cannot start the module runtime: {e}"))?;
    let clock: Arc<dyn Clock> = Arc::new(SystemClock::new());
    let mut rc = ResolverConfig::new(config.resolver_socket.as_str());
    rc.deadline = config.resolver_deadline();
    let resolver = {
        let _on = runtime.enter();
        GrpcResolver::start(rc, Arc::clone(&clock)).map_err(|e| e.to_string())?
    };
    let cache = Cache::new(
        CacheConfig {
            capacity: config.cache_capacity,
            ttl_cap: config.cache_ttl_cap(),
        },
        Arc::clone(&clock),
    );
    let brain = Brain::new(
        cache,
        Arc::new(resolver),
        Arc::new(RuntimeSpawner(runtime.handle().clone())),
        Arc::clone(&clock),
        config.settings(credentials),
    );
    Ok(TpxConfig {
        shared: Arc::new(Shared {
            brain,
            metrics,
            clock,
            runtime: Some(runtime),
        }),
    })
}

/// The SDK's filter config factory. A config that does not parse, or a
/// credential file that cannot be read, fails the Envoy config load.
pub fn new_http_filter_config<EC: EnvoyHttpFilterConfig, EHF: EnvoyHttpFilter>(
    envoy: &mut EC,
    _name: &str,
    config: &[u8],
) -> Option<Box<dyn HttpFilterConfig<EHF>>> {
    match build(envoy, config) {
        Ok(c) => Some(Box::new(c)),
        Err(e) => {
            envoy_log_error!("tpx: {e}");
            None
        }
    }
}

impl<EHF: EnvoyHttpFilter> HttpFilterConfig<EHF> for TpxConfig {
    fn new_http_filter(&self, _envoy: &mut EHF) -> Box<dyn HttpFilter<EHF>> {
        Box::new(TpxFilter {
            filter: self.shared.brain.filter(),
            shared: Arc::clone(&self.shared),
        })
    }
}

struct TpxFilter {
    filter: Filter<GrpcResolver>,
    shared: Arc<Shared>,
}

const fn headers_status(s: HeadersStatus) -> ReqHeaders {
    match s {
        HeadersStatus::Continue => ReqHeaders::Continue,
        HeadersStatus::Stop => ReqHeaders::StopIteration,
    }
}

const fn body_status(s: BodyStatus) -> ReqBody {
    match s {
        BodyStatus::Continue => ReqBody::Continue,
        BodyStatus::Buffer => ReqBody::StopIterationAndBuffer,
        BodyStatus::Watermark => ReqBody::StopIterationAndWatermark,
        BodyStatus::Stop => ReqBody::StopIterationNoBuffer,
    }
}

impl<EHF: EnvoyHttpFilter> HttpFilter<EHF> for TpxFilter {
    fn on_request_headers(&mut self, envoy: &mut EHF, end_of_stream: bool) -> ReqHeaders {
        let mut a = Actions {
            envoy,
            metrics: &self.shared.metrics,
        };
        headers_status(self.filter.on_request_headers(&mut a, end_of_stream))
    }

    fn on_request_body(&mut self, envoy: &mut EHF, end_of_stream: bool) -> ReqBody {
        let mut a = Actions {
            envoy,
            metrics: &self.shared.metrics,
        };
        body_status(self.filter.on_request_body(&mut a, end_of_stream))
    }

    fn on_request_trailers(&mut self, envoy: &mut EHF) -> ReqTrailers {
        let mut a = Actions {
            envoy,
            metrics: &self.shared.metrics,
        };
        match self.filter.on_request_trailers(&mut a) {
            HeadersStatus::Continue => ReqTrailers::Continue,
            HeadersStatus::Stop => ReqTrailers::StopIteration,
        }
    }

    fn on_scheduled(&mut self, envoy: &mut EHF, event_id: u64) {
        if event_id != EVENT_RESOLVED {
            return;
        }
        let mut a = Actions {
            envoy,
            metrics: &self.shared.metrics,
        };
        self.filter.on_scheduled(&mut a);
    }

    fn on_response_headers(&mut self, envoy: &mut EHF, end_of_stream: bool) -> RespHeaders {
        let mut a = Actions {
            envoy,
            metrics: &self.shared.metrics,
        };
        match self.filter.on_response_headers(&mut a, end_of_stream) {
            HeadersStatus::Continue => RespHeaders::Continue,
            HeadersStatus::Stop => RespHeaders::StopIteration,
        }
    }

    fn on_response_body(&mut self, envoy: &mut EHF, end_of_stream: bool) -> RespBody {
        let mut a = Actions {
            envoy,
            metrics: &self.shared.metrics,
        };
        match self.filter.on_response_body(&mut a, end_of_stream) {
            BodyStatus::Continue => RespBody::Continue,
            BodyStatus::Buffer => RespBody::StopIterationAndBuffer,
            BodyStatus::Watermark => RespBody::StopIterationAndWatermark,
            BodyStatus::Stop => RespBody::StopIterationNoBuffer,
        }
    }

    fn on_response_trailers(&mut self, envoy: &mut EHF) -> RespTrailers {
        let mut a = Actions {
            envoy,
            metrics: &self.shared.metrics,
        };
        match self.filter.on_response_trailers(&mut a) {
            HeadersStatus::Continue => RespTrailers::Continue,
            HeadersStatus::Stop => RespTrailers::StopIteration,
        }
    }

    fn on_stream_complete(&mut self, envoy: &mut EHF) {
        let s = &self.shared;
        s.metrics
            .export_cache(envoy, s.clock.now().as_nanos(), || s.brain.cache().stats());
    }
}
