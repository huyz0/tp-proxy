//! Three-leg latency for P01 (direct, Envoy only, Envoy plus module), plus the
//! module's pause-and-resume path with a 0 ms "resolve" so the scheduler hop is
//! isolated. One worker Envoy, closed loop, keep-alive.
//!
//!     cargo run --release --bin bench -- [requests] [concurrency]

use std::time::{Duration, Instant};

use tpx_p01_harness::*;

fn pct(sorted: &[Duration], p: f64) -> f64 {
    let i = ((sorted.len() as f64 - 1.0) * p).round() as usize;
    sorted[i].as_secs_f64() * 1e6
}

async fn run(c: &Client, url: &str, h: &[(&str, &str)], n: usize, conc: usize) -> (Vec<Duration>, Duration) {
    // warm
    for _ in 0..200 {
        send(c, "GET", url, h, empty()).await;
    }
    let start = Instant::now();
    let mut tasks = Vec::new();
    for _ in 0..conc {
        let c = c.clone();
        let url = url.to_string();
        let h: Vec<(String, String)> = h.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        tasks.push(tokio::spawn(async move {
            let h: Vec<(&str, &str)> = h.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
            let mut lat = Vec::with_capacity(n / conc);
            for _ in 0..n / conc {
                let t = Instant::now();
                let (s, _, _) = send(&c, "GET", &url, &h, empty()).await;
                assert_eq!(s, 200);
                lat.push(t.elapsed());
            }
            lat
        }));
    }
    let mut all = Vec::new();
    for t in tasks {
        all.extend(t.await.unwrap());
    }
    let wall = start.elapsed();
    all.sort();
    (all, wall)
}

#[tokio::main(flavor = "multi_thread", worker_threads = 4)]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    let n: usize = args.get(1).and_then(|v| v.parse().ok()).unwrap_or(20000);
    let conc: usize = args.get(2).and_then(|v| v.parse().ok()).unwrap_or(1);
    let f = Fixture::start().await;
    let c = http1_client();
    let path = "/v2/namespaces/ns/query";
    let direct = format!("http://127.0.0.1:{}{path}", f.envoy.ports.up_a);
    let plain = format!("http://127.0.0.1:{}{path}", f.envoy.ports.plain);
    let module = f.module_url(path);
    let rewrite = [("x-probe-tenant", "t"), ("x-probe-region", "nomirror")];
    let resume = [("x-probe-tenant", "t"), ("x-probe-region", "nomirror"), ("x-probe-pause-ms", "0")];
    let callout = [("x-probe-tenant", "t"), ("x-probe-region", "nomirror"), ("x-probe-callout", "1")];
    let legs: [(&str, &str, &[(&str, &str)]); 5] = [
        ("direct", &direct, &[]),
        ("envoy", &plain, &[]),
        ("envoy+module (hit)", &module, &rewrite),
        ("envoy+module (resume)", &module, &resume),
        ("envoy+module (callout)", &module, &callout),
    ];
    println!("requests={n} concurrency={conc} envoy --concurrency 1");
    println!("{:<24} {:>9} {:>9} {:>9} {:>9} {:>10}", "leg", "p50 us", "p90 us", "p99 us", "mean us", "req/s");
    for (name, url, h) in legs {
        let (lat, wall) = run(&c, url, h, n, conc).await;
        let mean = lat.iter().map(|d| d.as_secs_f64()).sum::<f64>() / lat.len() as f64 * 1e6;
        println!(
            "{:<24} {:>9.1} {:>9.1} {:>9.1} {:>9.1} {:>10.0}",
            name,
            pct(&lat, 0.50),
            pct(&lat, 0.90),
            pct(&lat, 0.99),
            mean,
            lat.len() as f64 / wall.as_secs_f64()
        );
    }
}
