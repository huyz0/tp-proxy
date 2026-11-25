//! Helpers for the `scale` Docker tier (P12): closed-loop load from many
//! clients straight to a container's address, percentiles, container
//! anonymous memory from its cgroup, and the records the gate judges.

#![allow(clippy::disallowed_methods)]
// measuring real latency is the point

use std::time::{Duration, Instant};

use serde_json::{Value, json};
use tpx_testkit::Running;

use super::CLIENT_TOKEN;

/// Where the records go: `target/perf/`.
pub fn record(file: &str, v: &Value) {
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../target/perf");
    std::fs::create_dir_all(dir).unwrap();
    let text = serde_json::to_string_pretty(v).unwrap();
    eprintln!("{file}: {text}");
    std::fs::write(format!("{dir}/{file}"), text).unwrap();
}

async fn docker(args: &[&str]) -> String {
    let out = tokio::process::Command::new("docker")
        .args(args)
        .output()
        .await
        .unwrap();
    assert!(out.status.success(), "docker {args:?}: {out:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_owned()
}

/// `http://<container ip>:<port>`: the host reaches the bridge network
/// directly, so load skips the Docker port proxy, whose own tail would
/// otherwise dominate what is measured.
pub async fn direct(r: &Running, port: u16) -> String {
    let ip = docker(&[
        "inspect",
        "-f",
        "{{range .NetworkSettings.Networks}}{{.IPAddress}}{{end}}",
        r.id(),
    ])
    .await;
    assert!(!ip.is_empty(), "{} has no address", r.id());
    format!("http://{ip}:{port}")
}

/// The container's anonymous memory in bytes, its heap and stacks, from
/// its cgroup's `memory.stat`: `rss` on cgroup v1, `anon` on v2. Not
/// `docker stats`, which on cgroup v1 also counts active page cache, so a
/// bridge appending to its spool seemed to grow by every byte it wrote.
pub fn memory(container: &str) -> u64 {
    let paths = [
        (
            format!("/sys/fs/cgroup/memory/docker/{container}/memory.stat"),
            "rss ",
        ),
        (
            format!("/sys/fs/cgroup/system.slice/docker-{container}.scope/memory.stat"),
            "anon ",
        ),
        (
            format!("/sys/fs/cgroup/docker/{container}/memory.stat"),
            "anon ",
        ),
    ];
    for (path, key) in &paths {
        if let Ok(stat) = std::fs::read_to_string(path) {
            return anon_bytes(&stat, key).unwrap_or_else(|| panic!("{path}: no {key}"));
        }
    }
    panic!("no cgroup memory.stat for container {container}");
}

/// The value of `key` (with its trailing space) in a `memory.stat`.
pub fn anon_bytes(stat: &str, key: &str) -> Option<u64> {
    stat.lines()
        .find_map(|l| l.strip_prefix(key))
        .and_then(|v| v.trim().parse().ok())
}

/// The `p`th percentile of sorted samples, in microseconds.
pub fn percentile(sorted: &[Duration], p: usize) -> u64 {
    let i = (sorted.len() * p / 100).min(sorted.len() - 1);
    u64::try_from(sorted[i].as_micros()).unwrap()
}

/// p50, p99 and the count of sorted samples.
pub fn summary(sorted: &[Duration]) -> Value {
    json!({
        "p50_us": percentile(sorted, 50),
        "p99_us": percentile(sorted, 99),
        "n": sorted.len(),
    })
}

/// One cache-hit query; `(status, took)`.
pub async fn query(
    http: &reqwest::Client,
    base: &str,
    ns: &str,
    tenant: Option<&str>,
) -> (u16, Duration) {
    let mut r = http
        .post(format!("{base}/v2/namespaces/{ns}/query"))
        .bearer_auth(CLIENT_TOKEN)
        .json(&json!({"rank_by": ["id", "asc"], "top_k": 1}));
    if let Some(t) = tenant {
        r = r.header("x-tenant", t);
    }
    let t = Instant::now();
    match r.send().await {
        Ok(resp) => {
            let status = resp.status().as_u16();
            let _ = resp.bytes().await;
            (status, t.elapsed())
        }
        Err(_) => (0, t.elapsed()),
    }
}

/// The two legs a load alternates between: a base URL and the tenant to
/// send as.
pub type Legs = [(String, Option<&'static str>); 2];

/// Per leg, every latency of a 200 answer; and the count of others.
pub type PerLeg = ([Vec<Duration>; 2], usize);

/// Gather each client's results.
async fn gather(tasks: Vec<tokio::task::JoinHandle<PerLeg>>) -> PerLeg {
    let mut all: [Vec<Duration>; 2] = [Vec::new(), Vec::new()];
    let mut bad = 0;
    for t in tasks {
        let (got, b) = t.await.unwrap();
        for (a, g) in all.iter_mut().zip(got) {
            a.extend(g);
        }
        bad += b;
    }
    for a in &mut all {
        a.sort_unstable();
    }
    (all, bad)
}

/// One request on leg `l`, counted into `out`.
async fn one(http: &reqwest::Client, legs: &Legs, l: usize, out: &mut PerLeg) {
    let (base, tenant) = &legs[l];
    let (status, took) = query(http, base, "ns", *tenant).await;
    if status == 200 {
        out.0[l].push(took);
    } else {
        out.1 += 1;
    }
}

/// `c` clients query back to back until `until`, each on its own
/// connection, each alternating between the two legs request by request,
/// so both legs see the same host at the same moments.
pub async fn closed_loop(http: &reqwest::Client, c: usize, legs: &Legs, until: Instant) -> PerLeg {
    let tasks = (0..c)
        .map(|i| {
            let (http, legs) = (http.clone(), legs.clone());
            tokio::spawn(async move {
                let mut out: PerLeg = Default::default();
                let mut k = i;
                while Instant::now() < until {
                    one(&http, &legs, k % 2, &mut out).await;
                    k += 1;
                }
                out
            })
        })
        .collect();
    gather(tasks).await
}

/// `c` clients share `rate` requests a second until `until`, alternating
/// legs as [`closed_loop`] does, paced and staggered so they do not arrive
/// in lockstep; a client whose answer is late skips the ticks it missed.
pub async fn paced_loop(
    http: &reqwest::Client,
    c: usize,
    rate: f64,
    legs: &Legs,
    until: Instant,
) -> PerLeg {
    #[allow(clippy::cast_precision_loss)]
    let every = Duration::from_secs_f64(c as f64 / rate);
    let tasks = (0..c)
        .map(|i| {
            let (http, legs) = (http.clone(), legs.clone());
            let offset = every * u32::try_from(i).unwrap() / u32::try_from(c).unwrap();
            tokio::spawn(async move {
                let start = tokio::time::Instant::now() + offset;
                let mut tick = tokio::time::interval_at(start, every);
                tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                let mut out: PerLeg = Default::default();
                let mut k = i;
                loop {
                    tick.tick().await;
                    if Instant::now() >= until {
                        break;
                    }
                    one(&http, &legs, k % 2, &mut out).await;
                    k += 1;
                }
                out
            })
        })
        .collect();
    gather(tasks).await
}

/// A client whose pool keeps a connection per concurrent request.
pub fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .pool_max_idle_per_host(1024)
        .tcp_nodelay(true)
        .build()
        .unwrap()
}

/// Memory samples of one container: the first after warm-up and the
/// last minute's, with the growth between them in percent.
#[derive(Debug, Default)]
pub struct Memory {
    pub samples: Vec<(Duration, u64)>,
}

impl Memory {
    /// Mean bytes over samples taken in `[from, to)`.
    fn mean(&self, from: Duration, to: Duration) -> Option<u64> {
        let s: Vec<u64> = self
            .samples
            .iter()
            .filter(|(t, _)| *t >= from && *t < to)
            .map(|(_, b)| *b)
            .collect();
        (!s.is_empty()).then(|| s.iter().sum::<u64>() / s.len() as u64)
    }

    /// `{warm_bytes, end_bytes, growth_pct}` for a run of `total`: warm-up
    /// is its first sixth; the baseline the minute after it, the end its
    /// last minute.
    pub fn judge(&self, total: Duration) -> Value {
        let warm = total / 6;
        let minute = Duration::from_mins(1).min(total / 6);
        let base = self.mean(warm, warm + minute).unwrap_or(0);
        let end = self.mean(total.saturating_sub(minute), total).unwrap_or(0);
        #[allow(clippy::cast_precision_loss)]
        let growth = if base == 0 {
            100.0
        } else {
            (end as f64 - base as f64) / base as f64 * 100.0
        };
        // One sample a minute, `[seconds, bytes]`, to show the curve.
        let series: Vec<Value> = self
            .samples
            .iter()
            .step_by(6)
            .map(|(t, b)| json!([t.as_secs(), b]))
            .collect();
        json!({"warm_bytes": base, "end_bytes": end, "growth_pct": growth,
               "samples": self.samples.len(), "series": series})
    }
}
