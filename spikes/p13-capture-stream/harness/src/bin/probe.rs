//! `cargo run --release --bin probe -- <scenario>`: latency | refuse | down | slow | huge | all

use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use bytes::Bytes;
use tpx_p13_harness::*;

fn pct(v: &mut [u128], p: f64) -> u128 {
    v.sort_unstable();
    v[((v.len() as f64 - 1.0) * p) as usize]
}

async fn stack(workers: usize, start_bridge: bool) -> (Ports, Envoy, Bridge, Log) {
    let p = Ports::new();
    let log = Log::default();
    start_upstream("up", p.up, log.clone()).await;
    let bridge = Bridge::default();
    if start_bridge {
        bridge.start(p.bridge).await;
    }
    let e = Envoy::start(&p, workers).await;
    (p, e, bridge, log)
}

async fn latency() {
    let (p, _e, b, _log) = stack(2, true).await;
    let c = http1_client();
    let body = Bytes::from(vec![b'x'; 1024]);
    let fast = std::env::var("FAST").is_ok();
    let cap: &[(&str, &str)] = if fast { &[("x-cap", "1"), ("x-cap-fast", "1")] } else { &[("x-cap", "1")] };
    let legs: [(&str, u16, &[(&str, &str)]); 3] = [
        ("plain", p.plain, &[]),
        ("module", p.module, &[]),
        ("capture", p.module, cap),
    ];
    let n = 3000;
    let mut t: [Vec<u128>; 3] = Default::default();
    for round in 0..n + 100 {
        for k in 0..3 {
            let i = (round + k) % 3;
            let (_, port, h) = legs[i];
            let url = format!("http://127.0.0.1:{port}/v2/namespaces/a");
            let s = Instant::now();
            let (st, _, _) = send(&c, "POST", &url, h, full(body.clone())).await;
            assert_eq!(st, 200);
            if round >= 100 {
                t[i].push(s.elapsed().as_micros());
            }
        }
    }
    let diff = |a: usize, b: usize| {
        let mut d: Vec<i128> = (0..n).map(|r| t[a][r] as i128 - t[b][r] as i128).collect();
        d.sort_unstable();
        d[n / 2]
    };
    println!(
        "latency 1 KiB, {n} rounds: p50 plain {} module {} capture {} us; p99 capture {} us; capture over module (paired p50) {} us, module over plain {} us; acks {}",
        pct(&mut t[0].clone(), 0.5),
        pct(&mut t[1].clone(), 0.5),
        pct(&mut t[2].clone(), 0.5),
        pct(&mut t[2].clone(), 0.99),
        diff(2, 1),
        diff(1, 0),
        b.stats.acks.load(Ordering::Relaxed),
    );
}

async fn refuse() {
    let (p, _e, b, log) = stack(1, true).await;
    b.cfg.lock().unwrap().refuse = true;
    let c = http1_client();
    let url = format!("http://127.0.0.1:{}/v2/namespaces/refused", p.module);
    let s = Instant::now();
    let (st, _, body) = send(&c, "POST", &url, &[("x-cap", "1")], full("{}")).await;
    let took = s.elapsed();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let reached = log.all().iter().filter(|r| r.path.contains("refused")).count();
    println!("refuse: status {st} body {:?} in {took:?}; upstream saw {reached}", String::from_utf8_lossy(&body));
}

async fn down() {
    let (p, _e, _b, log) = stack(1, false).await;
    let c = http1_client();
    let url = format!("http://127.0.0.1:{}/v2/namespaces/down", p.module);
    let s = Instant::now();
    let (st, _, body) = send(&c, "POST", &url, &[("x-cap", "1")], full("{}")).await;
    let took = s.elapsed();
    tokio::time::sleep(Duration::from_millis(200)).await;
    let reached = log.all().iter().filter(|r| r.path.contains("down")).count();
    println!("down: status {st} body {:?} in {took:?}; upstream saw {reached}", String::from_utf8_lossy(&body));
}

/// `clients` back-to-back writes of `size` bytes for `secs`, the bridge reading
/// each stream at `rate`; with `window`, the probe's per-stream flow control.
async fn load(label: &str, clients: usize, size: usize, secs: u64, rate: u64, window: Option<u64>) {
    let (p, e, b, _log) = stack(2, true).await;
    {
        let mut cfg = b.cfg.lock().unwrap();
        cfg.read_rate = rate;
        cfg.progress = window.is_some();
    }
    let base = e.allocated().await;
    let body = Bytes::from(vec![b'y'; size]);
    let until = Instant::now() + Duration::from_secs(secs);
    let w = window.map(|w| w.to_string());
    let mut tasks = Vec::new();
    for _ in 0..clients {
        let body = body.clone();
        let w = w.clone();
        let url = format!("http://127.0.0.1:{}/v2/namespaces/load", p.module);
        tasks.push(tokio::spawn(async move {
            let c = http1_client();
            let (mut ok, mut lat) = (0u64, Vec::new());
            let mut ends = std::collections::BTreeMap::<String, u64>::new();
            while Instant::now() < until {
                let mut h = vec![("x-cap", "1")];
                if let Some(w) = &w {
                    h.push(("x-cap-window", w.as_str()));
                }
                let s = Instant::now();
                let (st, hdrs, _) = send(&c, "POST", &url, &h, full(body.clone())).await;
                let end = hdrs.get("x-cap-end").map(|v| v.to_str().unwrap().to_owned()).unwrap_or_else(|| format!("none:{st}"));
                *ends.entry(end).or_default() += 1;
                if st == 200 {
                    ok += 1;
                    lat.push(s.elapsed().as_micros());
                }
            }
            (ok, lat, ends)
        }));
    }
    let mut peak = 0;
    while Instant::now() < until {
        peak = peak.max(e.allocated().await);
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let (mut ok, mut lat) = (0, Vec::new());
    let mut ends = std::collections::BTreeMap::<String, u64>::new();
    for t in tasks {
        let (o, l, en) = t.await.unwrap();
        ok += o;
        lat.extend(l);
        for (k, v) in en {
            *ends.entry(k).or_default() += v;
        }
    }
    println!("{label} ends: {ends:?}");
    let p99 = if lat.is_empty() { 0 } else { pct(&mut lat, 0.99) };
    println!(
        "{label}: {clients} clients x {} KiB, bridge {} MiB/s a stream, window {window:?}: {ok} writes ({:.1}/s), acks {}, p99 {} ms, Envoy heap {} -> peak {} MiB, bridge max open {}",
        size >> 10,
        rate >> 20,
        ok as f64 / secs as f64,
        b.stats.acks.load(Ordering::Relaxed),
        p99 / 1000,
        base >> 20,
        peak >> 20,
        b.stats.max_open.load(Ordering::Relaxed),
    );
}

#[tokio::main]
async fn main() {
    let which = std::env::args().nth(1).unwrap_or_else(|| "all".into());
    let all = which == "all";
    if all || which == "latency" {
        latency().await;
    }
    if all || which == "refuse" {
        refuse().await;
    }
    if all || which == "down" {
        down().await;
    }
    if all || which == "slow" {
        load("slow", 32, 2 << 20, 15, 20 << 20, None).await;
        load("slow", 32, 2 << 20, 15, 20 << 20, Some(1 << 20)).await;
    }
    if all || which == "huge" {
        load("huge", 1, 97 << 20, 15, 20 << 20, None).await;
        load("huge", 1, 97 << 20, 15, 20 << 20, Some(4 << 20)).await;
    }
}
