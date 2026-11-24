//! P01 probe module. Throwaway code: it exists to answer Q1 to Q5 in
//! `docs/plan/phases/P01-envoy-spike.md` on stock Envoy v1.37.0, not to be
//! production code. Production starts in P07 (`tpx-module`).
//!
//! Behaviour is driven by `x-probe-*` request headers so one build answers
//! every question:
//!
//! - `x-probe-pause-ms: N`   stand-in for a resolver miss. The header phase
//!   returns `StopIteration`, a task sleeps N ms on the module's own Tokio
//!   runtime, then commits to the SDK scheduler; `on_scheduled` applies the
//!   rewrite and calls `continue_decoding` (Q1).
//! - `x-probe-region: b`     the "resolved" region. Sets `x-tpx-cluster` and
//!   clears the route cache so header-matched routes pick the cluster (Q2).
//! - `x-probe-tenant: t`     rewrites `/v2/namespaces/{ns}` to `{t}__{ns}` and
//!   sets `x-tpx-tenant` for the access log (Q2, Q4).
//! - `x-probe-credential: k` the per-tenant upstream credential. Written to
//!   filter state only, never to a request header or dynamic metadata; an
//!   upstream filter on the turbopuffer clusters turns it into
//!   `authorization` (Q3). The client's own `authorization` is removed.
//! - `x-probe-callout: 1`   the Q1 fallback: instead of the runtime, make an
//!   Envoy-native HTTP callout to the `resolver` cluster from the worker and
//!   resume in `on_http_callout_done` (measured against the scheduler path).
//! - `x-probe-inject: bytes` inserted right after the first `{` of the request
//!   body while the body streams through (no buffering); `content-length` is
//!   removed (Q5).

use std::sync::Arc;
use std::time::{Duration, Instant};

use envoy_proxy_dynamic_modules_rust_sdk::*;

declare_init_functions!(init, new_http_filter_config_fn);

fn init() -> bool {
    true
}

fn new_http_filter_config_fn<EC: EnvoyHttpFilterConfig, EHF: EnvoyHttpFilter>(
    envoy_filter_config: &mut EC,
    _name: &str,
    config: &[u8],
) -> Option<Box<dyn HttpFilterConfig<EHF>>> {
    // `{"runtime_threads": N}`; anything else is ignored. Parsed by hand so the
    // probe has no dependency beyond the SDK and Tokio.
    let cfg = String::from_utf8_lossy(config);
    let threads = cfg
        .split("\"runtime_threads\"")
        .nth(1)
        .and_then(|rest| {
            rest.trim_start_matches([':', ' '])
                .split(|c: char| !c.is_ascii_digit())
                .next()
                .and_then(|n| n.parse::<usize>().ok())
        })
        .unwrap_or(1);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(threads)
        .thread_name("tpx-probe-rt")
        .enable_time()
        .build()
        .ok()?;
    let metrics = Metrics {
        requests: envoy_filter_config.define_counter("tpx_probe_requests_total").ok()?,
        paused: envoy_filter_config.define_counter("tpx_probe_paused_total").ok()?,
        injected: envoy_filter_config.define_counter("tpx_probe_injected_total").ok()?,
        resume_overshoot_us: envoy_filter_config
            .define_histogram("tpx_probe_resume_overshoot_us")
            .ok()?,
    };
    Some(Box::new(ProbeConfig {
        shared: Arc::new(Shared { runtime, metrics }),
    }))
}

#[derive(Clone, Copy)]
struct Metrics {
    requests: EnvoyCounterId,
    paused: EnvoyCounterId,
    injected: EnvoyCounterId,
    resume_overshoot_us: EnvoyHistogramId,
}

struct Shared {
    runtime: tokio::runtime::Runtime,
    metrics: Metrics,
}

struct ProbeConfig {
    shared: Arc<Shared>,
}

impl<EHF: EnvoyHttpFilter> HttpFilterConfig<EHF> for ProbeConfig {
    fn new_http_filter(&self, _envoy: &mut EHF) -> Box<dyn HttpFilter<EHF>> {
        Box::new(ProbeFilter {
            shared: self.shared.clone(),
            plan: Plan::default(),
            paused_at: None,
            pause_for: Duration::ZERO,
            inject_pending: false,
        })
    }
}

/// What the "resolver" decided for this request, read from the probe headers.
#[derive(Default)]
struct Plan {
    region: Option<String>,
    tenant: Option<String>,
    credential: Option<String>,
    inject: Option<Vec<u8>>,
}

struct ProbeFilter {
    shared: Arc<Shared>,
    plan: Plan,
    /// Set while the header phase is stopped waiting for the scheduler.
    paused_at: Option<Instant>,
    pause_for: Duration,
    /// True until the injection bytes have been written into the body.
    inject_pending: bool,
}

const SCHED_RESOLVED: u64 = 1;

fn header<EHF: EnvoyHttpFilter>(envoy: &EHF, name: &str) -> Option<String> {
    envoy
        .get_request_header_value(name)
        .map(|v| String::from_utf8_lossy(v.as_slice()).into_owned())
}

impl ProbeFilter {
    /// Apply the routing decision to the request headers. Runs on the worker,
    /// either inline (cache-hit path) or from `on_scheduled` (miss path).
    fn apply<EHF: EnvoyHttpFilter>(&mut self, envoy: &mut EHF) {
        if let Some(tenant) = &self.plan.tenant {
            if let Some(path) = header(envoy, ":path") {
                if let Some(rest) = path.strip_prefix("/v2/namespaces/") {
                    let new = format!("/v2/namespaces/{tenant}__{rest}");
                    envoy.set_request_header(":path", new.as_bytes());
                }
            }
            envoy.set_request_header("x-tpx-tenant", tenant.as_bytes());
        }
        // The client's credential for the proxy must never go upstream, to the
        // mirror, or to the log.
        envoy.remove_request_header("authorization");
        if let Some(cred) = &self.plan.credential {
            // Not a header: the mirror copies downstream headers, so the
            // credential travels as filter state and only an upstream filter
            // on the turbopuffer clusters turns it into a header. Not dynamic
            // metadata either: the gRPC access log sends every dynamic
            // metadata namespace to its receiver (the capture bridge).
            envoy.set_filter_state_bytes(b"tpx.credential", cred.as_bytes());
        }
        if self.plan.inject.is_some() {
            envoy.remove_request_header("content-length");
            self.inject_pending = true;
        }
        if let Some(region) = &self.plan.region {
            envoy.set_request_header("x-tpx-cluster", region.as_bytes());
        }
        for h in [
            "x-probe-pause-ms",
            "x-probe-region",
            "x-probe-tenant",
            "x-probe-credential",
            "x-probe-inject",
        ] {
            envoy.remove_request_header(h);
        }
        // Re-match routes on the final headers (`x-tpx-cluster`, `:path`).
        envoy.clear_route_cache();
    }

    /// Insert the pending bytes after the first `{` of `data`. Returns the new
    /// chunk, or `None` if `data` holds no `{` yet (keep scanning next chunk).
    fn splice(&mut self, data: &[u8]) -> Option<Vec<u8>> {
        let pos = data.iter().position(|&b| b == b'{')?;
        let insert = self.plan.inject.as_deref().unwrap_or_default();
        let mut out = Vec::with_capacity(data.len() + insert.len());
        out.extend_from_slice(&data[..=pos]);
        out.extend_from_slice(insert);
        out.extend_from_slice(&data[pos + 1..]);
        self.inject_pending = false;
        Some(out)
    }
}

impl<EHF: EnvoyHttpFilter> HttpFilter<EHF> for ProbeFilter {
    fn on_request_headers(
        &mut self,
        envoy: &mut EHF,
        _end_of_stream: bool,
    ) -> abi::envoy_dynamic_module_type_on_http_filter_request_headers_status {
        let m = self.shared.metrics;
        let _ = envoy.increment_counter(m.requests, 1);
        self.plan = Plan {
            region: header(envoy, "x-probe-region"),
            tenant: header(envoy, "x-probe-tenant"),
            credential: header(envoy, "x-probe-credential"),
            inject: header(envoy, "x-probe-inject").map(String::into_bytes),
        };
        if header(envoy, "x-probe-callout").is_some() {
            let (res, _id) = envoy.send_http_callout(
                "resolver",
                vec![(":method", b"GET"), (":path", b"/resolve"), ("host", b"resolver")],
                None,
                1000,
            );
            if res == abi::envoy_dynamic_module_type_http_callout_init_result::Success {
                self.paused_at = Some(Instant::now());
                return abi::envoy_dynamic_module_type_on_http_filter_request_headers_status::StopIteration;
            }
            envoy.send_response(503, Vec::new(), Some(b"callout failed"), None);
            return abi::envoy_dynamic_module_type_on_http_filter_request_headers_status::StopIteration;
        }
        let pause_ms = header(envoy, "x-probe-pause-ms").and_then(|v| v.parse::<u64>().ok());
        match pause_ms {
            Some(ms) => {
                let _ = envoy.increment_counter(m.paused, 1);
                // The resolver miss: work happens off the worker, and the
                // scheduler brings the result back to this filter's thread.
                let scheduler = envoy.new_scheduler();
                self.pause_for = Duration::from_millis(ms);
                self.paused_at = Some(Instant::now());
                self.shared.runtime.spawn(async move {
                    if ms > 0 {
                        tokio::time::sleep(Duration::from_millis(ms)).await;
                    }
                    scheduler.commit(SCHED_RESOLVED);
                });
                abi::envoy_dynamic_module_type_on_http_filter_request_headers_status::StopIteration
            }
            None => {
                self.apply(envoy);
                abi::envoy_dynamic_module_type_on_http_filter_request_headers_status::Continue
            }
        }
    }

    fn on_scheduled(&mut self, envoy: &mut EHF, event_id: u64) {
        if event_id != SCHED_RESOLVED {
            return;
        }
        let Some(start) = self.paused_at.take() else { return };
        let overshoot = start.elapsed().saturating_sub(self.pause_for);
        let _ = envoy.record_histogram_value(
            self.shared.metrics.resume_overshoot_us,
            overshoot.as_micros() as u64,
        );
        self.apply(envoy);
        // Body that arrived during the pause was held by Envoy (we returned
        // StopIterationAndWatermark); inject into it before releasing it.
        if self.inject_pending && envoy.get_buffered_request_body_size() > 0 {
            let data: Vec<u8> = envoy
                .get_buffered_request_body()
                .map(|s| s.iter().flat_map(|b| b.as_slice().to_vec()).collect())
                .unwrap_or_default();
            if let Some(new) = self.splice(&data) {
                envoy.drain_buffered_request_body(data.len());
                envoy.append_buffered_request_body(&new);
                let _ = envoy.increment_counter(self.shared.metrics.injected, 1);
            }
        }
        envoy.continue_decoding();
    }

    fn on_http_callout_done(
        &mut self,
        envoy: &mut EHF,
        _callout_id: u64,
        result: abi::envoy_dynamic_module_type_http_callout_result,
        _response_headers: Option<&[(EnvoyBuffer, EnvoyBuffer)]>,
        _response_body: Option<&[EnvoyBuffer]>,
    ) {
        self.paused_at = None;
        if result != abi::envoy_dynamic_module_type_http_callout_result::Success {
            envoy.send_response(503, Vec::new(), Some(b"resolver unavailable"), None);
            return;
        }
        self.apply(envoy);
        envoy.continue_decoding();
    }

    fn on_request_body(
        &mut self,
        envoy: &mut EHF,
        _end_of_stream: bool,
    ) -> abi::envoy_dynamic_module_type_on_http_filter_request_body_status {
        if self.paused_at.is_some() {
            // Still resolving. Returning Continue here would release the
            // stopped headers early, so hold the data with flow control
            // instead of a hard buffer limit.
            return abi::envoy_dynamic_module_type_on_http_filter_request_body_status::StopIterationAndWatermark;
        }
        if self.inject_pending {
            // Copy only this chunk (not the body) to splice into it.
            let data: Vec<u8> = envoy
                .get_received_request_body()
                .map(|s| s.iter().flat_map(|b| b.as_slice().to_vec()).collect())
                .unwrap_or_default();
            if let Some(new) = self.splice(&data) {
                envoy.drain_received_request_body(data.len());
                envoy.append_received_request_body(&new);
                let _ = envoy.increment_counter(self.shared.metrics.injected, 1);
            }
        }
        abi::envoy_dynamic_module_type_on_http_filter_request_body_status::Continue
    }
}
