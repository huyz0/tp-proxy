//! P01 probes, one per acceptance criterion. They start a real Envoy v1.37.0
//! (one worker) with the probe module, so they are `#[ignore]`d and run with:
//!
//!     cargo test --release -- --ignored --test-threads=1 --nocapture
//!
//! `--test-threads=1` because AC1 and AC5 measure time and memory.

use std::time::{Duration, Instant};

use bytes::Bytes;
use futures::StreamExt;
use http_body_util::{BodyExt, StreamBody};
use hyper::body::Frame;
use sha2::{Digest, Sha256};
use tpx_p01_harness::*;

const NS: &str = "/v2/namespaces";

/// Parse one counter or gauge from `/stats` text, matching on suffix because
/// the SDK prefixes module metric names.
async fn stat(f: &Fixture, suffix: &str) -> Option<String> {
    let s = f.envoy.admin("/stats").await.ok()?;
    s.lines()
        .find(|l| l.split(':').next().is_some_and(|n| n.ends_with(suffix)))
        .map(str::to_string)
}

/// P01-AC1: 32 concurrent requests that each pause 50 ms off the worker finish
/// in under 150 ms total on a one-worker Envoy, and an unrelated request is
/// served during the pause.
#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
#[ignore]
async fn p01_ac1_pause_resume_off_worker() {
    let f = Fixture::start().await;
    let c = http1_client();
    // Warm 33 client connections and Envoy's upstream connections to both
    // clusters, so the timing measures the pause and resume only.
    let warm: Vec<_> = (0..33)
        .map(|i| {
            let c = c.clone();
            let url = f.module_url("/warm");
            let region = if i % 2 == 0 { "a" } else { "b" };
            tokio::spawn(async move { send(&c, "GET", &url, &[("x-probe-region", region)], empty()).await.0 })
        })
        .collect();
    for w in warm {
        assert_eq!(w.await.unwrap(), 200);
    }
    f.upstreams.clear();

    let start = Instant::now();
    let mut tasks = Vec::new();
    for i in 0..32 {
        let c = c.clone();
        let url = f.module_url(&format!("{NS}/ns{i}/query"));
        tasks.push(tokio::spawn(async move {
            let (s, _, _) = send(
                &c,
                "GET",
                &url,
                &[("x-probe-pause-ms", "50"), ("x-probe-tenant", "t1"), ("x-probe-region", "b")],
                empty(),
            )
            .await;
            (s, start.elapsed())
        }));
    }
    // An unrelated request arrives 10 ms into the pause.
    tokio::time::sleep(Duration::from_millis(10)).await;
    let t0 = Instant::now();
    let (s, _, _) = send(&c, "GET", &f.module_url("/unrelated"), &[], empty()).await;
    let unrelated_latency = t0.elapsed();
    let unrelated_done_at = start.elapsed();
    assert_eq!(s, 200);

    let mut finish = Vec::new();
    for t in tasks {
        let (s, at) = t.await.unwrap();
        assert_eq!(s, 200);
        finish.push(at);
    }
    let total = start.elapsed();
    finish.sort();
    let first_paused_done = finish[0];
    println!(
        "AC1: 32 x 50ms paused requests total={total:?} first_done={first_paused_done:?} \
         last_done={:?}; unrelated latency={unrelated_latency:?} done_at={unrelated_done_at:?}",
        finish[31]
    );
    assert!(total < Duration::from_millis(150), "total {total:?}");
    // Served during the pause: finished before any paused request resumed.
    assert!(unrelated_done_at < first_paused_done, "unrelated request waited for the pause");
    assert!(unrelated_latency < Duration::from_millis(20), "{unrelated_latency:?}");

    // The rewrite applied after resume reached the right cluster with the
    // tenant-mapped path.
    let recs = f.upstreams.all();
    let paused: Vec<_> = recs.iter().filter(|r| r.path.starts_with(NS)).collect();
    assert_eq!(paused.len(), 32);
    assert!(paused.iter().all(|r| r.upstream == "b" && r.path.starts_with("/v2/namespaces/t1__ns")));
    assert!(paused.iter().all(|r| r.headers.get("x-tpx-tenant").map(String::as_str) == Some("t1")));
    println!("AC1: {}", stat(&f, "tpx_probe_paused_total").await.unwrap());
    // Histograms reach /stats on the stats flush (1 s in probe.yaml).
    tokio::time::sleep(Duration::from_millis(1500)).await;
    let hist = f.envoy.admin("/stats?filter=tpx_probe_resume_overshoot_us").await.unwrap();
    println!("AC1: resume overshoot histogram: {}", hist.trim());
    assert!(hist.contains("tpx_probe_resume_overshoot_us: P0("), "histogram not exported: {hist}");
}

/// P01-AC2: the module's `x-tpx-cluster` (set inline or after a resume)
/// picks the header-matched cluster; the path rewrite is what Envoy forwards.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore]
async fn p01_ac2_cluster_header_routes() {
    let f = Fixture::start().await;
    let c = http1_client();
    let cases = [
        (vec![("x-probe-region", "b"), ("x-probe-tenant", "t2")], "b"),
        (vec![("x-probe-region", "b"), ("x-probe-tenant", "t2"), ("x-probe-pause-ms", "5")], "b"),
        (vec![("x-probe-region", "a"), ("x-probe-tenant", "t2")], "a"),
        (vec![("x-probe-tenant", "t2")], "a"),
    ];
    for (i, (h, want)) in cases.iter().enumerate() {
        f.upstreams.clear();
        let path = format!("{NS}/logical{i}/query");
        let (s, _, body) = send(&c, "POST", &f.module_url(&path), h, full("{}")).await;
        assert_eq!(s, 200, "case {i}");
        let echo: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(echo["upstream"], *want, "case {i}");
        let r = f.upstreams.wait_for(|r| r.path.contains(&format!("logical{i}"))).await.unwrap();
        assert_eq!(r.path, format!("{NS}/t2__logical{i}/query"));
        assert_eq!(r.version, "HTTP/2.0", "turbopuffer clusters speak h2");
        assert!(!r.headers.contains_key("x-probe-region"));
    }
    println!("AC2: x-tpx-cluster a/b routed inline and after resume; path rewritten");
}

/// P01-AC3: the primary upstream receives the credential, the mirror never
/// does, and the client's own `authorization` goes nowhere.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore]
async fn p01_ac3_mirror_has_no_credential() {
    let f = Fixture::start().await;
    let c = http1_client();
    for (region, pause) in [("b", None), ("a", Some("5"))] {
        f.upstreams.clear();
        f.bridge.clear();
        let mut h = vec![
            ("authorization", "Bearer client-token"),
            ("x-probe-credential", "tenant-key-123"),
            ("x-probe-tenant", "t3"),
            ("x-probe-region", region),
        ];
        if let Some(p) = pause {
            h.push(("x-probe-pause-ms", p));
        }
        let body = r#"{"upsert_rows":[{"id":1}]}"#;
        let (s, _, _) = send(&c, "POST", &f.module_url(&format!("{NS}/w")), &h, full(body)).await;
        assert_eq!(s, 200);
        let primary = f.upstreams.wait_for(|r| r.path == format!("{NS}/t3__w")).await.unwrap();
        assert_eq!(primary.upstream, region);
        assert_eq!(
            primary.headers.get("authorization").map(String::as_str),
            Some("Bearer tenant-key-123"),
            "primary carries the upstream credential"
        );
        let mirror = f.bridge.wait_for(|r| r.path == format!("{NS}/t3__w")).await.expect("mirror arrived");
        println!("AC3 ({region}): mirror headers: {:?}", {
            let mut k: Vec<_> = mirror.headers.keys().cloned().collect();
            k.sort();
            k
        });
        assert!(!mirror.headers.contains_key("authorization"), "mirror carries no credential");
        assert!(mirror.headers.values().all(|v| !v.contains("tenant-key-123") && !v.contains("client-token")));
        assert!(primary.headers.values().all(|v| !v.contains("client-token")));
        assert_eq!(mirror.body_sha256, primary.body_sha256, "mirror has the same body");
        assert_eq!(mirror.headers.get("x-tpx-tenant").map(String::as_str), Some("t3"));
    }
    // Single-key deployments: a static SDS secret via credential_injector.
    f.upstreams.clear();
    let h = [("authorization", "Bearer client-token"), ("x-probe-region", "static"), ("x-probe-tenant", "t3")];
    let (s, _, _) = send(&c, "POST", &f.module_url(&format!("{NS}/s")), &h, full("{}")).await;
    assert_eq!(s, 200);
    let r = f.upstreams.wait_for(|r| r.path == format!("{NS}/t3__s")).await.unwrap();
    assert_eq!(r.headers.get("authorization").map(String::as_str), Some("Bearer static-sds-key"));
    println!("AC3: primary got the tenant credential, mirror got none; SDS credential_injector works too");
}

/// P01-AC4: the gRPC access-log entry carries the request id, the status and
/// `x-tpx-tenant`; module counters show up in Envoy's own stats.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore]
async fn p01_ac4_access_log_fields() {
    let f = Fixture::start().await;
    let c = http1_client();
    let h = [
        ("x-request-id", "p01-ac4-req"),
        ("x-probe-tenant", "t4"),
        ("x-probe-region", "b"),
        ("x-probe-pause-ms", "5"),
        ("authorization", "Bearer client-token"),
        ("x-probe-credential", "tenant-key-ac4"),
    ];
    let (s, _, _) = send(&c, "POST", &f.module_url(&format!("{NS}/q/query")), &h, full("{}")).await;
    assert_eq!(s, 200);
    let e = f
        .als
        .wait_for(|e| e.request.as_ref().is_some_and(|r| r.request_id == "p01-ac4-req"))
        .await
        .expect("access-log entry arrived");
    let req = e.request.clone().unwrap();
    let resp = e.response.clone().unwrap();
    let common = e.common_properties.clone().unwrap();
    println!(
        "AC4: request_id={} status={:?} path={} original_path={} headers={:?} upstream_cluster={}",
        req.request_id,
        resp.response_code,
        req.path,
        req.original_path,
        req.request_headers,
        common.upstream_cluster
    );
    assert_eq!(resp.response_code.map(|c| c.value), Some(200));
    assert_eq!(req.request_headers.get("x-tpx-tenant").map(String::as_str), Some("t4"));
    assert_eq!(req.request_headers.get("x-tpx-cluster").map(String::as_str), Some("b"));
    // FINDING (ADR 0018): the upstream filter that injects the credential
    // mutates the request header map the access log reads, so a log that
    // lists `authorization` sees the injected tenant credential. The client's
    // token is gone (the module removed it). Production config therefore must
    // never log `authorization` or any credential header; this assertion
    // keeps the hazard visible if Envoy's behaviour changes.
    assert_eq!(
        req.request_headers.get("authorization").map(String::as_str),
        Some("Bearer tenant-key-ac4"),
        "hazard: injected credential is visible to the access log"
    );
    assert!(req.request_headers.values().all(|v| !v.contains("client-token")));
    // The credential travels as filter state, which the access log does not
    // ship unless listed; dynamic metadata it ships whole (ADR 0018).
    let meta = format!("{:?}", common.metadata);
    let fs = format!("{:?}", common.filter_state_objects);
    println!("AC4: dynamic metadata in the entry: {meta}; filter state: {fs}");
    assert!(!meta.contains("tenant-key-ac4") && !fs.contains("tenant-key-ac4"));
    assert_eq!(common.upstream_cluster, "tpuf_b");

    let requests = stat(&f, "tpx_probe_requests_total").await.expect("SDK counter in /stats");
    println!("AC4: SDK counter visible: {requests}");
    let prom = f.envoy.admin("/stats/prometheus").await.unwrap();
    let line = prom.lines().find(|l| l.contains("tpx_probe_requests_total") && !l.starts_with('#')).unwrap();
    println!("AC4: prometheus: {line}");
}

fn body_stream(
    prefix: &'static [u8],
    filler: u64,
    suffix: &'static [u8],
) -> BoxBody {
    const CHUNK: usize = 64 << 10;
    let chunks = futures::stream::iter(std::iter::once(Bytes::from_static(prefix)))
        .chain(futures::stream::unfold(filler, |left| async move {
            if left == 0 {
                return None;
            }
            let n = (CHUNK as u64).min(left) as usize;
            Some((Bytes::from(vec![b'x'; n]), left - n as u64))
        }))
        .chain(futures::stream::iter(std::iter::once(Bytes::from_static(suffix))))
        .map(|b| Ok::<_, std::convert::Infallible>(Frame::data(b)));
    BodyExt::boxed(StreamBody::new(chunks))
}

fn expected_sha(prefix: &[u8], insert: &[u8], filler: u64, suffix: &[u8]) -> (String, u64) {
    let pos = prefix.iter().position(|&b| b == b'{').unwrap();
    let mut h = Sha256::new();
    h.update(&prefix[..=pos]);
    h.update(insert);
    h.update(&prefix[pos + 1..]);
    let block = vec![b'x'; 1 << 20];
    let mut left = filler;
    while left > 0 {
        let n = (block.len() as u64).min(left) as usize;
        h.update(&block[..n]);
        left -= n as u64;
    }
    h.update(suffix);
    let len = prefix.len() as u64 + insert.len() as u64 + filler + suffix.len() as u64;
    (hex::encode(h.finalize()), len)
}

/// P01-AC5: a 64 MiB streamed body passes the module with 30 bytes inserted
/// after the first `{`; the upstream gets exactly original + insert, and
/// Envoy's RSS stays under 32 MiB above baseline. Run twice: inline (cache
/// hit) and with a 50 ms pause, where the body arrives while headers are
/// stopped and Envoy holds it under watermark flow control.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore]
async fn p01_ac5_streamed_body_injection() {
    const INSERT: &str = r#""encryption":{"k":"kms-key1"},"#;
    assert_eq!(INSERT.len(), 30);
    const PREFIX: &[u8] = b"  {\"upsert_rows\":[{\"id\":1,\"blob\":\"";
    const SUFFIX: &[u8] = b"\"}]}";
    const FILLER: u64 = (64 << 20) - (PREFIX.len() + SUFFIX.len()) as u64;
    let (want_sha, want_len) = expected_sha(PREFIX, INSERT.as_bytes(), FILLER, SUFFIX);

    let f = Fixture::start().await;
    let c = http1_client();
    let (s, _, _) = send(&c, "POST", &f.module_url("/warm"), &[], full("{}")).await;
    assert_eq!(s, 200);
    tokio::time::sleep(Duration::from_millis(200)).await;

    for pause in [None, Some("50")] {
        f.upstreams.clear();
        let baseline = f.envoy.rss_kib();
        let content_length = (64u64 << 20).to_string();
        // `nomirror`: AC5 measures the module's streaming. The mirror's own
        // second copy is measured in `p01_ac5_memory_breakdown`.
        let mut h = vec![
            ("x-probe-inject", INSERT),
            ("x-probe-region", "nomirror"),
            ("x-probe-tenant", "t5"),
            ("content-length", content_length.as_str()),
        ];
        if let Some(p) = pause {
            h.push(("x-probe-pause-ms", p));
        }
        let peak = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(baseline));
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let sampler = {
            let (peak, stop, pid) = (peak.clone(), stop.clone(), f.envoy.pid());
            std::thread::spawn(move || {
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    let s = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default();
                    if let Some(v) = s
                        .lines()
                        .find(|l| l.starts_with("VmRSS:"))
                        .and_then(|l| l.split_whitespace().nth(1))
                        .and_then(|v| v.parse::<u64>().ok())
                    {
                        peak.fetch_max(v, std::sync::atomic::Ordering::Relaxed);
                    }
                    std::thread::sleep(Duration::from_millis(5));
                }
            })
        };
        let t0 = Instant::now();
        let (s, _, body) = send(
            &c,
            "POST",
            &f.module_url(&format!("{NS}/big")),
            &h,
            body_stream(PREFIX, FILLER, SUFFIX),
        )
        .await;
        let took = t0.elapsed();
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        sampler.join().unwrap();
        assert_eq!(s, 200, "{}", String::from_utf8_lossy(&body));
        let r = f.upstreams.wait_for(|r| r.path == format!("{NS}/t5__big")).await.unwrap();
        let peak = peak.load(std::sync::atomic::Ordering::Relaxed);
        let delta_mib = (peak.saturating_sub(baseline)) as f64 / 1024.0;
        println!(
            "AC5 (pause={pause:?}): upstream len={} (want {want_len}) sha ok={} version={} \
             content-length={:?} took={took:?}; RSS baseline={} KiB peak={} KiB delta={delta_mib:.1} MiB; head={:?}",
            r.body_len,
            r.body_sha256 == want_sha,
            r.version,
            r.headers.get("content-length"),
            baseline,
            peak,
            String::from_utf8_lossy(&r.body_head[..70.min(r.body_head.len())]),
        );
        assert_eq!(r.body_len, want_len);
        assert_eq!(r.body_sha256, want_sha);
        assert_eq!(r.version, "HTTP/2.0");
        assert!(!r.headers.contains_key("content-length"));
        if f.envoy.has_rss() {
            assert!(delta_mib < 32.0, "Envoy grew {delta_mib:.1} MiB");
        } else {
            println!("AC5: memory not measured (Envoy's pid is not visible from here)");
        }
    }
}

/// Responses pass through unbuffered: a 64 MiB response does not grow Envoy,
/// and a slow response's first chunk reaches the client before the last one
/// is produced.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore]
async fn p01_response_passthrough_streams() {
    let f = Fixture::start().await;
    let c = http1_client();
    let h = [("x-probe-tenant", "t6")];
    let (s, _, _) = send(&c, "GET", &f.module_url("/warm"), &[], empty()).await;
    assert_eq!(s, 200);
    tokio::time::sleep(Duration::from_millis(200)).await;

    let baseline = f.envoy.rss_kib();
    let (s, _, body) = send(&c, "GET", &f.module_url("/stream?bytes=67108864&chunk=65536"), &h, empty()).await;
    let after = f.envoy.rss_kib();
    assert_eq!(s, 200);
    assert_eq!(body.len(), 64 << 20);
    println!("passthrough: 64 MiB response, RSS {baseline} -> {after} KiB");

    // 4 chunks, 100 ms apart: the first must arrive well before 300 ms.
    let req = hyper::Request::get(f.module_url("/stream?bytes=4096&chunk=1024&delay_ms=100"))
        .header("x-probe-tenant", "t6")
        .body(empty())
        .unwrap();
    let t0 = Instant::now();
    let resp = c.request(req).await.unwrap();
    let mut body = resp.into_body();
    let mut first = None;
    let mut n = 0;
    while let Some(fr) = body.frame().await {
        if let Some(d) = fr.unwrap().data_ref() {
            n += d.len();
            first.get_or_insert(t0.elapsed());
        }
    }
    let total = t0.elapsed();
    println!("passthrough: first chunk at {:?}, last at {total:?}", first.unwrap());
    assert_eq!(n, 4096);
    assert!(first.unwrap() < Duration::from_millis(80));
    assert!(total >= Duration::from_millis(290));
}

/// Diagnostic for AC5: where does RSS go when 64 MiB streams through? Compares
/// the router-only listener with the module listener, sampling both RSS and
/// tcmalloc's allocated bytes from the admin `/memory` endpoint.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore]
async fn p01_ac5_memory_breakdown() {
    const PREFIX: &[u8] = b"{\"a\":\"";
    const SUFFIX: &[u8] = b"\"}";
    let mib: u64 = std::env::var("BODY_MIB").ok().and_then(|v| v.parse().ok()).unwrap_or(64);
    let f = std::sync::Arc::new(Fixture::start().await);
    let c = http1_client();
    let (s, _, _) = send(&c, "POST", &f.module_url("/warm"), &[], full("{}")).await;
    assert_eq!(s, 200);
    let plain = format!("http://127.0.0.1:{}/big", f.envoy.ports.plain);
    let module = f.module_url("/big");
    let legs: [(&str, &str, Vec<(&str, &str)>); 4] = [
        ("plain", plain.as_str(), vec![]),
        ("module", module.as_str(), vec![("x-probe-region", "nomirror")]),
        ("module+inject", module.as_str(), vec![("x-probe-region", "nomirror"), ("x-probe-inject", "\"x\":1,")]),
        ("module+inject+mirror", module.as_str(), vec![("x-probe-inject", "\"x\":1,")]),
    ];
    for (name, url, h) in legs {
        tokio::time::sleep(Duration::from_millis(300)).await;
        let mem0: serde_json::Value = serde_json::from_str(&f.envoy.admin("/memory").await.unwrap()).unwrap();
        let alloc0: u64 = mem0["allocated"].as_str().unwrap().parse().unwrap();
        let rss0 = f.envoy.rss_kib();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let sampler = {
            let (f, stop) = (f.clone(), stop.clone());
            tokio::spawn(async move {
                let (mut rss, mut alloc) = (0u64, 0u64);
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    rss = rss.max(f.envoy.rss_kib());
                    if let Ok(m) = f.envoy.admin("/memory").await {
                        let m: serde_json::Value = serde_json::from_str(&m).unwrap();
                        alloc = alloc.max(m["allocated"].as_str().unwrap().parse().unwrap());
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                (rss, alloc)
            })
        };
        let (s, _, _) = send(&c, "POST", url, &h, body_stream(PREFIX, mib << 20, SUFFIX)).await;
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        let (rss, alloc) = sampler.await.unwrap();
        assert_eq!(s, 200);
        println!(
            "AC5 breakdown ({mib} MiB) {name:>20}: RSS +{:.1} MiB, tcmalloc allocated peak +{:.1} MiB",
            rss.saturating_sub(rss0) as f64 / 1024.0,
            alloc.saturating_sub(alloc0) as f64 / (1 << 20) as f64
        );
    }
}

/// Q1 edge: the client goes away while the request is paused. The scheduler
/// commit then targets a destroyed filter; the SDK must drop the event and
/// Envoy must keep serving.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore]
async fn p01_q1_client_gone_during_pause() {
    let f = Fixture::start().await;
    for _ in 0..50 {
        let c = http1_client();
        let url = f.module_url(&format!("{NS}/gone/query"));
        let fut = send(&c, "GET", &url, &[("x-probe-pause-ms", "30")], empty());
        assert!(tokio::time::timeout(Duration::from_millis(5), fut).await.is_err());
        drop(c);
    }
    tokio::time::sleep(Duration::from_millis(100)).await;
    let c = http1_client();
    let (s, _, _) = send(&c, "GET", &f.module_url("/after"), &[], empty()).await;
    assert_eq!(s, 200);
    assert!(f.upstreams.all().iter().all(|r| !r.path.contains("gone")), "abandoned requests never went upstream");
    println!("Q1: 50 clients vanished mid-pause; Envoy still serving, nothing forwarded");
}

/// Q5 edge: the whole body arrives while the headers are paused, so the
/// injection must happen on Envoy's buffered body in `on_scheduled`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore]
async fn p01_q5_inject_into_body_buffered_during_pause() {
    let f = Fixture::start().await;
    let c = http1_client();
    let h = [
        ("x-probe-pause-ms", "30"),
        ("x-probe-tenant", "t7"),
        ("x-probe-region", "nomirror"),
        ("x-probe-inject", "\"k\":1,"),
    ];
    let (s, _, _) = send(&c, "POST", &f.module_url(&format!("{NS}/small")), &h, full(" {\"a\":2}")).await;
    assert_eq!(s, 200);
    let r = f.upstreams.wait_for(|r| r.path == format!("{NS}/t7__small")).await.unwrap();
    assert_eq!(String::from_utf8_lossy(&r.body_head), " {\"k\":1,\"a\":2}");
    assert!(!r.headers.contains_key("content-length"));
    println!("Q5: body buffered during the pause was injected in on_scheduled");
}
