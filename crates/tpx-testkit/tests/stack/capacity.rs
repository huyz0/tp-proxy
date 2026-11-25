//! Helpers for the `capacity` Docker tier: CPU sets for Envoy and for
//! everything else, Envoy's own CPU time from its cgroup, closed-loop load
//! against one target, and the bodies of bulk writes.

#![allow(clippy::disallowed_methods)]
// measuring real latency is the point

use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::CLIENT_TOKEN;
use super::scale::summary;

/// The CPUs in a `--cpuset-cpus` list such as `0-1,3`.
pub fn count_cpus(set: &str) -> usize {
    set.split(',')
        .map(|part| match part.split_once('-') {
            Some((a, b)) => b.parse::<usize>().unwrap() - a.parse::<usize>().unwrap() + 1,
            None => 1,
        })
        .sum()
}

/// Pin this process, every thread it has and every one it starts, to
/// `set`, so the load it generates stays off Envoy's CPUs.
pub fn pin_self(set: &str) {
    let pid = std::process::id().to_string();
    let out = std::process::Command::new("taskset")
        .args(["-a", "-cp", set, &pid])
        .output()
        .unwrap();
    assert!(out.status.success(), "taskset: {out:?}");
}

/// The CPU time a container has used, in nanoseconds, from its cgroup
/// (v1 `cpuacct.usage`, else v2 `cpu.stat`).
pub fn cpu_ns(container: &str) -> u64 {
    let v1 = format!("/sys/fs/cgroup/cpuacct/docker/{container}/cpuacct.usage");
    if let Ok(s) = std::fs::read_to_string(&v1) {
        return s.trim().parse().unwrap();
    }
    for v2 in [
        format!("/sys/fs/cgroup/system.slice/docker-{container}.scope/cpu.stat"),
        format!("/sys/fs/cgroup/docker/{container}/cpu.stat"),
    ] {
        if let Ok(s) = std::fs::read_to_string(&v2) {
            let usec = s
                .lines()
                .find_map(|l| l.strip_prefix("usage_usec "))
                .unwrap();
            return usec.trim().parse::<u64>().unwrap() * 1000;
        }
    }
    panic!("no cgroup CPU counter for container {container}");
}

/// Where load goes: a URL, the tenant to send as, and the body.
#[derive(Clone)]
pub struct Target {
    pub url: String,
    pub tenant: Option<&'static str>,
    pub body: bytes::Bytes,
}

/// One request to `t`; `(status, took)`, timed to the last response byte.
pub async fn send(http: &reqwest::Client, t: &Target) -> (u16, Duration) {
    let mut r = http
        .post(&t.url)
        .bearer_auth(CLIENT_TOKEN)
        .header("content-type", "application/json")
        .body(t.body.clone());
    if let Some(tenant) = t.tenant {
        r = r.header("x-tenant", tenant);
    }
    let at = Instant::now();
    match r.send().await {
        Ok(resp) => {
            let status = resp.status().as_u16();
            let ok = resp.bytes().await.is_ok();
            (if ok { status } else { 0 }, at.elapsed())
        }
        Err(_) => (0, at.elapsed()),
    }
}

/// `c` clients send to `t` back to back until `until`; the sorted
/// latencies of the 200s, and the count of everything else.
pub async fn blast(
    http: &reqwest::Client,
    c: usize,
    t: &Target,
    until: Instant,
) -> (Vec<Duration>, usize) {
    let tasks: Vec<_> = (0..c)
        .map(|_| {
            let (http, t) = (http.clone(), t.clone());
            tokio::spawn(async move {
                let (mut ok, mut bad) = (Vec::new(), 0);
                while Instant::now() < until {
                    match send(&http, &t).await {
                        (200, took) => ok.push(took),
                        _ => bad += 1,
                    }
                }
                (ok, bad)
            })
        })
        .collect();
    let (mut all, mut bad) = (Vec::new(), 0);
    for task in tasks {
        let (ok, b) = task.await.unwrap();
        all.extend(ok);
        bad += b;
    }
    all.sort_unstable();
    (all, bad)
}

/// `c` clients on `t` for `window` after a warm-up: requests a second,
/// latency, and what Envoy spent, as cores busy and CPU time per request.
#[allow(clippy::cast_precision_loss)]
pub async fn saturate(
    http: &reqwest::Client,
    c: usize,
    t: &Target,
    envoy: &str,
    window: Duration,
) -> Value {
    blast(http, c, t, Instant::now() + Duration::from_secs(2)).await;
    let (cpu0, at) = (cpu_ns(envoy), Instant::now());
    let (got, bad) = blast(http, c, t, at + window).await;
    let (cpu, secs) = (cpu_ns(envoy) - cpu0, at.elapsed().as_secs_f64());
    assert!(!got.is_empty(), "nothing answered 200 ({bad} failed)");
    let (n, cpu_s) = (got.len() as f64, cpu as f64 / 1e9);
    json!({
        "c": c,
        "rps": (n / secs).round(),
        "mib_per_s": (n * t.body.len() as f64 / secs / f64::from(1 << 20) * 10.0).round() / 10.0,
        "latency": summary(&got),
        "failed": bad,
        "envoy_cores_busy": (cpu_s / secs * 100.0).round() / 100.0,
        "envoy_cpu_us_per_request": (cpu_s / n * 1e7).round() / 10.0,
    })
}

/// A bulk upsert of `rows` rows, each an id, a 128-dimension vector and
/// three attributes: about 2 KiB a row of JSON, the shape of a real turbopuffer
/// write.
pub fn bulk(rows: usize) -> bytes::Bytes {
    let rows: Vec<Value> = (0..rows)
        .map(|i| {
            #[allow(clippy::cast_precision_loss)]
            let vector: Vec<f64> = (0..128)
                .map(|d| ((i * 131 + d * 7919) % 100_000) as f64 / 100_000.0 - 0.5)
                .collect();
            json!({
                "id": i,
                "vector": vector,
                "title": format!("document number {i} in the capacity run"),
                "category": format!("c{}", i % 17),
                "price": i % 1000,
            })
        })
        .collect();
    let body = json!({"upsert_rows": rows, "distance_metric": "cosine_distance"});
    serde_json::to_vec(&body).unwrap().into()
}

/// The median of `xs`.
pub fn median(mut xs: Vec<i128>) -> i128 {
    xs.sort_unstable();
    xs[xs.len() / 2]
}
