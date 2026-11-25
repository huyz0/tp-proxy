use std::time::{Duration, Instant};
use bytes::Bytes;
use tpx_p13_harness::*;
#[tokio::main]
async fn main() {
    let mb: usize = std::env::args().nth(1).and_then(|s| s.parse().ok()).unwrap_or(10);
    let rate: u64 = std::env::args().nth(2).and_then(|s| s.parse().ok()).unwrap_or(20);
    let p = Ports::new();
    let log = Log::default();
    start_upstream("up", p.up, log.clone()).await;
    let b = Bridge::default();
    b.cfg.lock().unwrap().read_rate = rate << 20;
    b.start(p.bridge).await;
    let e = Envoy::start(&p, 1).await;
    let c = http1_client();
    let url = format!("http://127.0.0.1:{}/v2/namespaces/one", p.module);
    let s = Instant::now();
    let (st, h, body) = send(&c, "POST", &url, &[("x-cap", "1")], full(Bytes::from(vec![b'z'; mb << 20]))).await;
    println!("status {st} in {:?} headers {h:?} body {:?}", s.elapsed(), String::from_utf8_lossy(&body[..body.len().min(200)]));
    tokio::time::sleep(Duration::from_millis(300)).await;
    println!("bridge bytes {} acks {} streams {}", b.stats.bytes.load(std::sync::atomic::Ordering::Relaxed), b.stats.acks.load(std::sync::atomic::Ordering::Relaxed), b.stats.streams.load(std::sync::atomic::Ordering::Relaxed));
    println!("{}", e.get("/stats?filter=cluster.bridge.upstream_rq|cluster.bridge.upstream_cx").await);
}
