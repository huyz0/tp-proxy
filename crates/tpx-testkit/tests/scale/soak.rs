//! P12-AC2 and P12-AC3: the soak. Cached tenants read and write (CMEK
//! injected, captured on the module) at a steady rate while a new tenant
//! arrives every second; a third of the way in the resolver is stopped for
//! two minutes. Memory is sampled every 10 s.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tokio::sync::Mutex;

use super::stack::capture::up_capturing;
use super::stack::scale::{Memory, client, direct, memory, record};
use super::stack::{Backend, CLIENT_TOKEN, Stack, up_for_latency};
use super::{leg_name, suffix};

/// The resolver is stopped this long.
const OUTAGE: Duration = Duration::from_mins(2);
/// A 503 this soon after the restarted resolver is ready still counts as
/// the outage's: the resolver client's reconnect backoff.
const RECOVERY: Duration = Duration::from_secs(5);
const TENANTS: usize = 8;
const WORKERS: usize = 8;
/// Per worker, so 200 requests a second in all: a steady load, not a
/// saturating one.
const EVERY: Duration = Duration::from_millis(40);

fn seconds() -> u64 {
    std::env::var("TPX_SOAK_SECONDS")
        .ok()
        .map_or(1800, |s| s.parse().expect("TPX_SOAK_SECONDS: seconds"))
}

#[derive(Default)]
struct Counts {
    requests: AtomicU64,
    writes_ok: AtomicU64,
    errors: AtomicU64,
}

async fn send(
    http: &reqwest::Client,
    base: &str,
    tenant: &str,
    ns: &str,
    write: Option<u64>,
) -> u16 {
    let r = match write {
        Some(id) => http
            .post(format!("{base}/v2/namespaces/{ns}"))
            .json(&json!({"upsert_rows": [{"id": id, "v": "soak"}]})),
        None => http
            .post(format!("{base}/v2/namespaces/{ns}/query"))
            .json(&json!({"rank_by": ["id", "asc"], "top_k": 1})),
    };
    match r
        .bearer_auth(CLIENT_TOKEN)
        .header("x-tenant", tenant)
        .send()
        .await
    {
        Ok(resp) => {
            let s = resp.status().as_u16();
            let _ = resp.bytes().await;
            s
        }
        Err(_) => 0,
    }
}

fn worker(
    w: usize,
    http: reqwest::Client,
    base: String,
    until: Instant,
    counts: Arc<Counts>,
    seen: Arc<Mutex<Vec<String>>>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(EVERY);
        let mut n: u64 = 0;
        while Instant::now() < until {
            tick.tick().await;
            n += 1;
            let i = (w + usize::try_from(n).unwrap()) % TENANTS;
            let (tenant, ns) = (format!("region-b-soak{i}"), format!("s{i}"));
            let write = n.is_multiple_of(5).then_some(n % 100);
            let status = send(&http, &base, &tenant, &ns, write).await;
            counts.requests.fetch_add(1, Ordering::Relaxed);
            if status == 200 {
                if write.is_some() {
                    counts.writes_ok.fetch_add(1, Ordering::Relaxed);
                }
            } else {
                counts.errors.fetch_add(1, Ordering::Relaxed);
                let mut s = seen.lock().await;
                if s.len() < 20 {
                    s.push(format!("{tenant} {ns} write={write:?}: {status}"));
                }
            }
        }
    })
}

/// Sample each container's memory every 10 s until `until`.
fn sampler(
    containers: Vec<(&'static str, String)>,
    start: Instant,
    until: Instant,
) -> tokio::task::JoinHandle<Vec<(&'static str, Memory)>> {
    tokio::spawn(async move {
        let mut out: Vec<(&'static str, Memory)> = containers
            .iter()
            .map(|(n, _)| (*n, Memory::default()))
            .collect();
        let mut tick = tokio::time::interval(Duration::from_secs(10));
        while Instant::now() < until {
            tick.tick().await;
            for (i, (_, r)) in containers.iter().enumerate() {
                let b = memory(r).await;
                out[i].1.samples.push((start.elapsed(), b));
            }
        }
        out
    })
}

/// `(at, status)` of one new tenant a second until `until`.
fn prober(
    http: reqwest::Client,
    base: String,
    start: Instant,
    until: Instant,
) -> tokio::task::JoinHandle<Vec<(Duration, u16)>> {
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        let mut out = Vec::new();
        let mut n = 0;
        while Instant::now() < until {
            tick.tick().await;
            n += 1;
            let at = start.elapsed();
            let status = send(&http, &base, &format!("region-b-new{n}"), "o", None).await;
            out.push((at, status));
        }
        out
    })
}

async fn stack(backend: Backend) -> Stack {
    match backend {
        Backend::Module => up_capturing("soak", json!({"join_timeout_ms": 2000})).await,
        Backend::ExtProc => up_for_latency("soak", false).await,
    }
}

/// The containers whose memory is watched, by name: Envoy, and the
/// service or the bridge where the stack has one.
fn watched(s: &Stack) -> Vec<(&'static str, String)> {
    let mut v = vec![("envoy", s.envoy.id().to_owned())];
    if let Some(x) = &s.extproc {
        v.push(("extproc", x.id().to_owned()));
    }
    if let Some(b) = &s.bridge {
        v.push(("bridge", b.id().to_owned()));
    }
    v
}

/// P12-AC2 and P12-AC3: the soak and its outage, recorded in `soak.json`
/// (or `soak-extproc.json`) for the gate's `Check::Soak`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "docker: cargo xtask e2e scale"]
async fn p12_ac2_ac3_a_soak_with_a_resolver_outage_is_recorded() {
    let total = Duration::from_secs(seconds());
    assert!(total >= OUTAGE * 2, "a soak shorter than {:?}", OUTAGE * 2);
    let backend = Backend::from_env();
    let s = stack(backend).await;
    let base = direct(&s.envoy, 10000).await;
    let http = client();
    warm(&http, &base).await;
    let counts = Arc::new(Counts::default());
    let seen = Arc::new(Mutex::new(Vec::new()));
    let start = Instant::now();
    let until = start + total;
    let workers: Vec<_> = (0..WORKERS)
        .map(|w| {
            worker(
                w,
                http.clone(),
                base.clone(),
                until,
                counts.clone(),
                seen.clone(),
            )
        })
        .collect();
    let probes = prober(http.clone(), base.clone(), start, until);
    let mem = sampler(watched(&s), start, until);

    tokio::time::sleep_until((start + total / 3).into()).await;
    let down_at = start.elapsed();
    s.resolver.kill().await.unwrap();
    tokio::time::sleep(OUTAGE).await;
    s.resolver.restart().await.unwrap();
    let up_at = start.elapsed();

    for w in workers {
        w.await.unwrap();
    }
    let probes = probes.await.unwrap();
    let mem = mem.await.unwrap();
    let (inside, outside, other) = judge_probes(&probes, down_at, up_at + RECOVERY);
    let capture = capture_counts(&s, counts.writes_ok.load(Ordering::Relaxed)).await;
    let memory: serde_json::Map<String, Value> = mem
        .iter()
        .map(|(n, m)| ((*n).to_owned(), m.judge(total)))
        .collect();
    let errors = counts.errors.load(Ordering::Relaxed);
    let rec = json!({
        "backend": leg_name(backend),
        "seconds": total.as_secs(),
        "requests": counts.requests.load(Ordering::Relaxed),
        "writes_ok": counts.writes_ok.load(Ordering::Relaxed),
        "errors": errors,
        "error_samples": *seen.lock().await,
        "outage": {"down_s": down_at.as_secs(), "up_s": up_at.as_secs()},
        "new_tenants": {"probes": probes.len(), "outage_503": inside, "other_503": outside, "unexpected": other},
        "memory": memory,
        "capture": capture,
    });
    record(&format!("soak{}.json", suffix(backend)), &rec);
    assert_eq!(errors, 0, "cached tenants saw errors: {rec}");
    assert_eq!((outside, other), (0, 0), "{rec}");
    assert!(inside > 0, "no new tenant saw the outage: {rec}");
}

/// Resolve every cached tenant once, with a write.
async fn warm(http: &reqwest::Client, base: &str) {
    for i in 0..TENANTS {
        let (t, ns) = (format!("region-b-soak{i}"), format!("s{i}"));
        assert_eq!(send(http, base, &t, &ns, Some(0)).await, 200);
    }
}

/// New-tenant probes: 503s inside `[down, up)`, 503s outside it, and
/// anything neither routed (the mock's 404) nor 503.
fn judge_probes(p: &[(Duration, u16)], down: Duration, up: Duration) -> (u64, u64, u64) {
    let (mut inside, mut outside, mut other) = (0, 0, 0);
    for (at, status) in p {
        match status {
            404 => {}
            503 if *at >= down && *at < up => inside += 1,
            503 => outside += 1,
            _ => other += 1,
        }
    }
    (inside, outside, other)
}

/// The bridge's counters once it has published every 2xx write (module
/// only; ext_proc does not capture).
async fn capture_counts(s: &Stack, writes_ok: u64) -> Value {
    if s.bridge.is_none() {
        return Value::Null;
    }
    let mut published = 0;
    for _ in 0..120 {
        published = s.bridge_total("tpx_bridge_published_total").await;
        if published >= writes_ok {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
    json!({
        "writes_ok": writes_ok,
        "published": published,
        "gap_total": s.bridge_total("tpx_bridge_gap_total").await,
        "gap_alert": s.bridge_total("tpx_bridge_gap_alert").await,
        "dropped": s.bridge_total("tpx_bridge_dropped_total").await,
        "dead_letters": s.bridge_total("tpx_bridge_dead_letters_total").await,
    })
}
