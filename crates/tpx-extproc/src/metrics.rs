//! The service's metrics, under the module's names (ADR 0019) so one
//! dashboard reads either backend, served as Prometheus text on a side
//! port. Labels are bounded: route, outcome, code. Never a tenant or a
//! namespace (docs/standards/observability.md).

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

use bytes::Bytes;
use http_body_util::Full;
use hyper::{Method, Response, StatusCode};
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio_stream::StreamExt as _;
use tpx_cache::CacheStats;
use tpx_filter::{Metric, Outcome, route_label};

/// Requests by route and outcome.
pub const REQUESTS: &str = "tpx_requests_total";
/// Local replies by error code.
pub const LOCAL_REPLIES: &str = "tpx_local_replies_total";
/// Captured requests' dealings with the bridge, by event (ADR 0037).
pub const CAPTURE: &str = "tpx_capture_total";
/// Time a stream waited on a resolve, in microseconds.
pub const RESOLVER_LATENCY: &str = "tpx_resolver_latency_us";
/// Resolves waited on, by outcome: `ok` or the gRPC code (M13).
pub const RESOLVER_OUTCOMES: &str = "tpx_resolver_outcomes_total";
/// Grants the proxy could not serve, by reason (M13).
pub const GRANT_ERRORS: &str = "tpx_grant_errors_total";
/// The process's resident set now, in bytes.
pub const RESIDENT: &str = "tpx_process_resident_bytes";
/// The process's peak resident set, in bytes (P11-AC4 reads it).
pub const PEAK_RESIDENT: &str = "tpx_process_peak_resident_bytes";
/// The path the side port answers with the metrics.
pub const PATH: &str = "/metrics";
/// Answers 200 while the process runs.
pub const LIVE: &str = "/live";
/// Answers 200 while the service takes streams, and 503 once it drains
/// (P17, H9 of the review).
pub const READY: &str = "/ready";

/// Histogram bucket bounds in microseconds.
const BUCKETS_US: [u64; 12] = [
    100, 250, 500, 1_000, 2_500, 5_000, 10_000, 25_000, 50_000, 100_000, 250_000, 1_000_000,
];

/// Every counter the service keeps.
#[derive(Debug, Default)]
pub struct Metrics {
    requests: Mutex<BTreeMap<(&'static str, &'static str), u64>>,
    local_replies: Mutex<BTreeMap<&'static str, u64>>,
    captures: Mutex<BTreeMap<&'static str, u64>>,
    resolver_outcomes: Mutex<BTreeMap<&'static str, u64>>,
    grant_errors: Mutex<BTreeMap<&'static str, u64>>,
    /// One per bucket bound, then the overflow.
    latency: [AtomicU64; BUCKETS_US.len() + 1],
    latency_sum_us: AtomicU64,
}

fn bump<K: Ord>(m: &Mutex<BTreeMap<K, u64>>, key: K) {
    *m.lock()
        .unwrap_or_else(PoisonError::into_inner)
        .entry(key)
        .or_insert(0) += 1;
}

impl Metrics {
    /// Count one event.
    pub fn record(&self, metric: Metric) {
        match metric {
            Metric::Request { route, outcome } => {
                bump(&self.requests, (route_label(route), outcome.as_str()));
                if let Outcome::Replied(code) = outcome {
                    bump(&self.local_replies, code.as_str());
                }
            }
            Metric::BodyRefused(code) => bump(&self.local_replies, code.as_str()),
            Metric::Capture(c) => bump(&self.captures, c.as_str()),
            Metric::ResolverOutcome(o) => bump(&self.resolver_outcomes, o),
            Metric::GrantError(r) => bump(&self.grant_errors, r),
            Metric::ResolverLatency(d) => {
                let us = u64::try_from(d.as_micros()).unwrap_or(u64::MAX);
                let i = BUCKETS_US
                    .iter()
                    .position(|b| us <= *b)
                    .unwrap_or(BUCKETS_US.len());
                if let Some(slot) = self.latency.get(i) {
                    slot.fetch_add(1, Ordering::Relaxed);
                }
                self.latency_sum_us.fetch_add(us, Ordering::Relaxed);
            }
        }
    }

    /// Everything as Prometheus text, with the cache's counters.
    #[must_use]
    pub fn render(&self, cache: &CacheStats) -> String {
        let mut out = String::with_capacity(2048);
        let _ = writeln!(out, "# TYPE {REQUESTS} counter");
        for ((route, outcome), n) in self
            .requests
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
        {
            let _ = writeln!(
                out,
                "{REQUESTS}{{route=\"{route}\",outcome=\"{outcome}\"}} {n}"
            );
        }
        let _ = writeln!(out, "# TYPE {LOCAL_REPLIES} counter");
        for (code, n) in self
            .local_replies
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
        {
            let _ = writeln!(out, "{LOCAL_REPLIES}{{code=\"{code}\"}} {n}");
        }
        for (name, label, map) in [
            (CAPTURE, "event", &self.captures),
            (RESOLVER_OUTCOMES, "outcome", &self.resolver_outcomes),
            (GRANT_ERRORS, "reason", &self.grant_errors),
        ] {
            let _ = writeln!(out, "# TYPE {name} counter");
            for (v, n) in map.lock().unwrap_or_else(PoisonError::into_inner).iter() {
                let _ = writeln!(out, "{name}{{{label}=\"{v}\"}} {n}");
            }
        }
        let _ = writeln!(out, "# TYPE {RESOLVER_LATENCY} histogram");
        let mut total = 0;
        for (i, slot) in self.latency.iter().enumerate() {
            total += slot.load(Ordering::Relaxed);
            let le = BUCKETS_US
                .get(i)
                .map_or_else(|| "+Inf".to_owned(), u64::to_string);
            let _ = writeln!(out, "{RESOLVER_LATENCY}_bucket{{le=\"{le}\"}} {total}");
        }
        let sum = self.latency_sum_us.load(Ordering::Relaxed);
        let _ = writeln!(out, "{RESOLVER_LATENCY}_sum {sum}");
        let _ = writeln!(out, "{RESOLVER_LATENCY}_count {total}");
        for (name, v) in [
            ("tpx_cache_hits", cache.hits),
            ("tpx_cache_stale_hits", cache.stale_hits),
            ("tpx_cache_misses", cache.misses),
            ("tpx_cache_negative_hits", cache.negative_hits),
            ("tpx_cache_joins", cache.joins),
            ("tpx_cache_evictions", cache.evictions),
            ("tpx_cache_refresh_errors", cache.refresh_errors),
        ] {
            let _ = writeln!(out, "# TYPE {name} gauge\n{name} {v}");
        }
        out
    }
}

/// The resident and peak resident set, in bytes, from the text of
/// `/proc/self/status` (`VmRSS`, `VmHWM`, in kB).
#[must_use]
pub fn process_memory(status: &str) -> (Option<u64>, Option<u64>) {
    let field = |name: &str| {
        status.lines().find_map(|l| {
            let kb = l.strip_prefix(name)?.trim().strip_suffix("kB")?;
            kb.trim().parse::<u64>().ok()?.checked_mul(1024)
        })
    };
    (field("VmRSS:"), field("VmHWM:"))
}

/// The memory gauges as Prometheus text: none where the status lacks them.
#[must_use]
pub fn render_memory(status: &str) -> String {
    let (rss, hwm) = process_memory(status);
    let mut out = String::new();
    for (name, v) in [(RESIDENT, rss), (PEAK_RESIDENT, hwm)] {
        if let Some(v) = v {
            let _ = writeln!(out, "# TYPE {name} gauge\n{name} {v}");
        }
    }
    out
}

/// Answer `GET /metrics` with `render()`, `GET /live` with 200, `GET
/// /ready` with 200 while `ready` holds and 503 once it does not, and 404
/// to anything else, on every connection `conns` yields (the binary's TCP
/// listener; tier 1 tests pass in-memory streams), until it ends.
pub async fn serve_metrics<C, Io, F>(mut conns: C, render: F, ready: Arc<AtomicBool>)
where
    C: tokio_stream::Stream<Item = io::Result<Io>> + Unpin,
    Io: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    F: Fn() -> String + Clone + Send + Sync + 'static,
{
    while let Some(conn) = conns.next().await {
        // A failed accept loses that connection, not the side port.
        let Ok(io) = conn else { continue };
        let render = render.clone();
        let ready = Arc::clone(&ready);
        tokio::spawn(async move {
            let svc = hyper::service::service_fn(move |req: hyper::Request<_>| {
                let get = req.method() == Method::GET;
                let (status, body) = match req.uri().path() {
                    PATH if get => (StatusCode::OK, render()),
                    LIVE if get => (StatusCode::OK, "live\n".to_owned()),
                    READY if get && ready.load(Ordering::Acquire) => {
                        (StatusCode::OK, "ready\n".to_owned())
                    }
                    READY if get => (StatusCode::SERVICE_UNAVAILABLE, "draining\n".to_owned()),
                    _ => (StatusCode::NOT_FOUND, String::new()),
                };
                async move {
                    let mut resp = Response::new(Full::new(Bytes::from(body)));
                    *resp.status_mut() = status;
                    resp.headers_mut().insert(
                        hyper::header::CONTENT_TYPE,
                        hyper::header::HeaderValue::from_static("text/plain; version=0.0.4"),
                    );
                    Ok::<_, std::convert::Infallible>(resp)
                }
            });
            let _ = hyper::server::conn::http1::Builder::new()
                .serve_connection(TokioIo::new(io), svc)
                .await;
        });
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tpx_core::{ErrorCode, Route};
    use tpx_filter::CacheResult;

    use super::*;

    fn line<'a>(text: &'a str, start: &str) -> Option<&'a str> {
        text.lines().find(|l| l.starts_with(start))
    }

    #[test]
    fn events_are_counted_under_bounded_labels() {
        let m = Metrics::default();
        let hit = Metric::Request {
            route: Some(Route::Query),
            outcome: Outcome::Routed(CacheResult::Hit),
        };
        m.record(hit);
        m.record(hit);
        m.record(Metric::Request {
            route: None,
            outcome: Outcome::Replied(ErrorCode::RouteNotSupported),
        });
        m.record(Metric::BodyRefused(ErrorCode::InvalidBody));
        m.record(Metric::ResolverLatency(Duration::from_micros(300)));
        m.record(Metric::ResolverLatency(Duration::from_secs(5)));
        m.record(Metric::Capture(tpx_filter::CaptureMetric::Lost));
        m.record(Metric::ResolverOutcome("deadline_exceeded"));
        m.record(Metric::GrantError("no_credential"));
        let text = m.render(&CacheStats {
            hits: 7,
            ..CacheStats::default()
        });
        assert!(
            text.contains("tpx_capture_total{event=\"capture_lost\"} 1"),
            "{text}"
        );
        assert_eq!(
            line(&text, "tpx_requests_total{route=\"query\",outcome=\"hit\"}"),
            Some("tpx_requests_total{route=\"query\",outcome=\"hit\"} 2")
        );
        assert!(
            text.contains(
                "tpx_requests_total{route=\"unknown\",outcome=\"route_not_supported\"} 1"
            )
        );
        assert!(text.contains("tpx_local_replies_total{code=\"route_not_supported\"} 1"));
        assert!(text.contains("tpx_local_replies_total{code=\"invalid_body\"} 1"));
        assert!(text.contains("tpx_resolver_latency_us_bucket{le=\"250\"} 0"));
        assert!(text.contains("tpx_resolver_latency_us_bucket{le=\"500\"} 1"));
        assert!(text.contains("tpx_resolver_latency_us_bucket{le=\"+Inf\"} 2"));
        assert!(text.contains("tpx_resolver_latency_us_count 2"));
        assert!(text.contains("tpx_resolver_latency_us_sum 5000300"));
        assert!(text.contains("tpx_cache_hits 7"));
        assert!(text.contains("tpx_resolver_outcomes_total{outcome=\"deadline_exceeded\"} 1"));
        assert!(text.contains("tpx_grant_errors_total{reason=\"no_credential\"} 1"));
    }

    #[test]
    fn memory_comes_from_the_status_text() {
        let status = "Name:\ttpx\nVmHWM:\t   2048 kB\nVmRSS:\t    1024 kB\n";
        assert_eq!(process_memory(status), (Some(1_048_576), Some(2_097_152)));
        let text = render_memory(status);
        assert!(
            text.contains("tpx_process_resident_bytes 1048576"),
            "{text}"
        );
        assert!(
            text.contains("tpx_process_peak_resident_bytes 2097152"),
            "{text}"
        );
        assert_eq!(process_memory("VmRSS: lots kB\n"), (None, None));
        assert_eq!(render_memory(""), "");
    }

    #[tokio::test]
    async fn p17_ac3_the_side_port_answers_metrics_live_and_ready_and_404s_the_rest() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let ready = Arc::new(AtomicBool::new(true));
        let get = |path: &'static str| {
            let ready = Arc::clone(&ready);
            async move {
                let (mut ours, theirs) = tokio::io::duplex(4096);
                let conns =
                    tokio_stream::iter([Err(io::Error::other("accept failed")), Ok(theirs)]);
                tokio::spawn(serve_metrics(conns, || "tpx_x 1\n".to_owned(), ready));
                let req = format!("GET {path} HTTP/1.1\r\nhost: m\r\nconnection: close\r\n\r\n");
                ours.write_all(req.as_bytes()).await.unwrap();
                let mut reply = String::new();
                ours.read_to_string(&mut reply).await.unwrap();
                reply
            }
        };
        let reply = get(PATH).await;
        assert!(reply.starts_with("HTTP/1.1 200 OK"), "{reply}");
        assert!(reply.contains("text/plain"), "{reply}");
        assert!(reply.ends_with("tpx_x 1\n"), "{reply}");
        assert!(get("/nope").await.starts_with("HTTP/1.1 404"));
        assert!(get(LIVE).await.starts_with("HTTP/1.1 200"));
        assert!(get(READY).await.starts_with("HTTP/1.1 200"));
        ready.store(false, Ordering::Release);
        assert!(
            get(READY).await.starts_with("HTTP/1.1 503"),
            "a draining service is not ready"
        );
        assert!(get(LIVE).await.starts_with("HTTP/1.1 200"));
    }
}
