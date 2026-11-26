//! SDK metrics (ADR 0019): defined in the config factory, exported by Envoy
//! as `dynamicmodulescustom.<name>` in `/stats` and unprefixed in
//! `/stats/prometheus`. Labels are bounded: route, outcome, code.

use std::sync::atomic::{AtomicU64, Ordering};

use envoy_proxy_dynamic_modules_rust_sdk::{
    EnvoyCounterVecId, EnvoyGaugeId, EnvoyHistogramId, EnvoyHttpFilter, EnvoyHttpFilterConfig,
};
use tpx_cache::CacheStats;
use tpx_core::ErrorCode;
use tpx_filter::{CaptureMetric, Metric, Outcome, route_label};

/// Requests by route and outcome.
pub const REQUESTS: &str = "tpx_requests_total";
/// Local replies by error code.
pub const LOCAL_REPLIES: &str = "tpx_local_replies_total";
/// Captured requests' dealings with the bridge, by event (ADR 0031).
pub const CAPTURE: &str = "tpx_capture_total";
/// Resolves waited on, by outcome: `ok` or the gRPC code (M13).
pub const RESOLVER_OUTCOMES: &str = "tpx_resolver_outcomes_total";
/// Grants the proxy could not serve, by reason (M13).
pub const GRANT_ERRORS: &str = "tpx_grant_errors_total";
/// Time a stream waited on a resolve, in microseconds.
pub const RESOLVER_LATENCY: &str = "tpx_resolver_latency_us";
/// The cache counters, as gauges set from `CacheStats` at most once a second.
pub const CACHE_GAUGES: [&str; 7] = [
    "tpx_cache_hits",
    "tpx_cache_stale_hits",
    "tpx_cache_misses",
    "tpx_cache_negative_hits",
    "tpx_cache_joins",
    "tpx_cache_evictions",
    "tpx_cache_refresh_errors",
];

const EXPORT_EVERY_NANOS: u64 = 1_000_000_000;

pub(crate) struct Metrics {
    requests: EnvoyCounterVecId,
    local_replies: EnvoyCounterVecId,
    capture: EnvoyCounterVecId,
    resolver_outcomes: EnvoyCounterVecId,
    grant_errors: EnvoyCounterVecId,
    resolver_latency: EnvoyHistogramId,
    cache: [EnvoyGaugeId; 7],
    /// When the cache gauges were last set, in `Clock::now` nanoseconds.
    exported_at: AtomicU64,
}

impl Metrics {
    pub(crate) fn define<EC: EnvoyHttpFilterConfig>(c: &mut EC) -> Option<Self> {
        let mut gauges = Vec::with_capacity(CACHE_GAUGES.len());
        for name in CACHE_GAUGES {
            gauges.push(c.define_gauge(name).ok()?);
        }
        Some(Self {
            requests: c.define_counter_vec(REQUESTS, &["route", "outcome"]).ok()?,
            local_replies: c.define_counter_vec(LOCAL_REPLIES, &["code"]).ok()?,
            capture: c.define_counter_vec(CAPTURE, &["event"]).ok()?,
            resolver_outcomes: c
                .define_counter_vec(RESOLVER_OUTCOMES, &["outcome"])
                .ok()?,
            grant_errors: c.define_counter_vec(GRANT_ERRORS, &["reason"]).ok()?,
            resolver_latency: c.define_histogram(RESOLVER_LATENCY).ok()?,
            cache: gauges.try_into().ok()?,
            exported_at: AtomicU64::new(0),
        })
    }

    pub(crate) fn record<EHF: EnvoyHttpFilter>(&self, envoy: &EHF, metric: Metric) {
        match metric {
            Metric::Request { route, outcome } => {
                let _ = envoy.increment_counter_vec(
                    self.requests,
                    &[route_label(route), outcome.as_str()],
                    1,
                );
                if let Outcome::Replied(code) = outcome {
                    let _ = envoy.increment_counter_vec(self.local_replies, &[code.as_str()], 1);
                }
            }
            Metric::BodyRefused(code) => {
                let _ = envoy.increment_counter_vec(self.local_replies, &[code.as_str()], 1);
            }
            Metric::Capture(c) => {
                let _ = envoy.increment_counter_vec(self.capture, &[c.as_str()], 1);
                if c == CaptureMetric::Unavailable {
                    let code = ErrorCode::CaptureUnavailable.as_str();
                    let _ = envoy.increment_counter_vec(self.local_replies, &[code], 1);
                }
            }
            Metric::ResolverLatency(d) => {
                let us = u64::try_from(d.as_micros()).unwrap_or(u64::MAX);
                let _ = envoy.record_histogram_value(self.resolver_latency, us);
            }
            Metric::ResolverOutcome(o) => {
                let _ = envoy.increment_counter_vec(self.resolver_outcomes, &[o], 1);
            }
            Metric::GrantError(r) => {
                let _ = envoy.increment_counter_vec(self.grant_errors, &[r], 1);
            }
        }
    }

    /// Set the cache gauges if a second has passed since the last time.
    /// One stream wins the slot; the rest skip at the cost of one load.
    pub(crate) fn export_cache<EHF: EnvoyHttpFilter>(
        &self,
        envoy: &EHF,
        now_nanos: u64,
        stats: impl FnOnce() -> CacheStats,
    ) {
        let last = self.exported_at.load(Ordering::Relaxed);
        if now_nanos.saturating_sub(last) < EXPORT_EVERY_NANOS
            || self
                .exported_at
                .compare_exchange(last, now_nanos, Ordering::Relaxed, Ordering::Relaxed)
                .is_err()
        {
            return;
        }
        let s = stats();
        let values = [
            s.hits,
            s.stale_hits,
            s.misses,
            s.negative_hits,
            s.joins,
            s.evictions,
            s.refresh_errors,
        ];
        for (id, v) in self.cache.iter().zip(values) {
            let _ = envoy.set_gauge(*id, v);
        }
    }
}
