//! P13.2 spike harness: a bridge stand-in that answers capture streams
//! the way ADR 0031 has the bridge do it, and an Envoy launcher for the
//! probe bootstrap.

use std::convert::Infallible;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use http_body_util::{BodyExt, StreamBody};
use hyper::body::{Frame, Incoming};
use hyper::{HeaderMap, Request, Response};
use hyper_util::rt::{TokioExecutor, TokioIo};
pub use tpx_p01_harness::{empty, free_port, full, http1_client, send, start_upstream, Log};

pub type BoxBody = http_body_util::combinators::BoxBody<Bytes, Infallible>;

/// How the bridge stand-in behaves; changed while it runs.
#[derive(Clone, Debug, Default)]
pub struct BridgeCfg {
    /// Bytes a second each stream's body is read at; 0 reads at once.
    pub read_rate: u64,
    /// Answer the headers with 503.
    pub refuse: bool,
    /// Report bytes read as 8-byte LE totals in the response body.
    pub progress: bool,
    /// Wait this long after the trailers before the ack.
    pub ack_delay: Duration,
}

#[derive(Default)]
pub struct BridgeStats {
    pub streams: AtomicU64,
    pub bytes: AtomicU64,
    pub acks: AtomicU64,
    pub open: AtomicU64,
    pub max_open: AtomicU64,
}

#[derive(Clone, Default)]
pub struct Bridge {
    pub cfg: Arc<Mutex<BridgeCfg>>,
    pub stats: Arc<BridgeStats>,
}

impl Bridge {
    /// Serve h2c capture streams on `port`, 1,024 streams a connection.
    pub async fn start(&self, port: u16) -> tokio::task::JoinHandle<()> {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await.unwrap();
        let this = self.clone();
        tokio::spawn(async move {
            loop {
                let Ok((sock, _)) = listener.accept().await else { continue };
                let _ = sock.set_nodelay(true);
                let this = this.clone();
                tokio::spawn(async move {
                    let svc = hyper::service::service_fn(move |req| {
                        let this = this.clone();
                        async move { Ok::<_, Infallible>(this.handle(req)) }
                    });
                    let mut b = hyper_util::server::conn::auto::Builder::new(TokioExecutor::new());
                    b.http2().max_concurrent_streams(1024);
                    let _ = b.serve_connection(TokioIo::new(sock), svc).await;
                });
            }
        })
    }

    fn handle(&self, req: Request<Incoming>) -> Response<BoxBody> {
        let cfg = self.cfg.lock().unwrap().clone();
        if cfg.refuse {
            let mut r = Response::new(empty());
            *r.status_mut() = hyper::StatusCode::SERVICE_UNAVAILABLE;
            return r;
        }
        let stats = self.stats.clone();
        stats.streams.fetch_add(1, Ordering::Relaxed);
        let open = stats.open.fetch_add(1, Ordering::Relaxed) + 1;
        stats.max_open.fetch_max(open, Ordering::Relaxed);
        let (tx, rx) = tokio::sync::mpsc::channel::<Frame<Bytes>>(64);
        let mut body = req.into_body();
        tokio::spawn(async move {
            let started = Instant::now();
            let (mut total, mut reported) = (0u64, 0u64);
            let mut status = None;
            while let Some(frame) = body.frame().await {
                let Ok(frame) = frame else { break };
                match frame.into_data() {
                    Ok(d) => {
                        total += d.len() as u64;
                        stats.bytes.fetch_add(d.len() as u64, Ordering::Relaxed);
                        if cfg.read_rate > 0 {
                            let due = Duration::from_secs_f64(total as f64 / cfg.read_rate as f64);
                            if let Some(wait) = due.checked_sub(started.elapsed()) {
                                tokio::time::sleep(wait).await;
                            }
                        }
                        if cfg.progress && total - reported >= 64 << 10 {
                            reported = total;
                            let _ = tx.send(Frame::data(Bytes::copy_from_slice(&total.to_le_bytes()))).await;
                        }
                    }
                    Err(f) => {
                        if let Ok(t) = f.into_trailers() {
                            status = trailer_status(&t);
                        }
                    }
                }
            }
            if cfg.progress && total != reported {
                let _ = tx.send(Frame::data(Bytes::copy_from_slice(&total.to_le_bytes()))).await;
            }
            if !cfg.ack_delay.is_zero() {
                tokio::time::sleep(cfg.ack_delay).await;
            }
            if status.is_some_and(|s| (200..300).contains(&s)) {
                let mut t = HeaderMap::new();
                t.insert("x-tpx-ack", "spooled".parse().unwrap());
                let _ = tx.send(Frame::trailers(t)).await;
                stats.acks.fetch_add(1, Ordering::Relaxed);
            }
            stats.open.fetch_sub(1, Ordering::Relaxed);
        });
        let stream = futures::stream::unfold(rx, |mut rx| async move {
            rx.recv().await.map(|f| (Ok::<_, Infallible>(f), rx))
        });
        Response::new(BodyExt::boxed(StreamBody::new(stream)))
    }
}

fn trailer_status(t: &HeaderMap) -> Option<u16> {
    t.get("x-tpx-status")?.to_str().ok()?.parse().ok()
}

pub struct Ports {
    pub admin: u16,
    pub module: u16,
    pub plain: u16,
    pub up: u16,
    pub bridge: u16,
}

impl Ports {
    pub fn new() -> Ports {
        Ports {
            admin: free_port(),
            module: free_port(),
            plain: free_port(),
            up: free_port(),
            bridge: free_port(),
        }
    }
}

pub struct Envoy {
    child: Child,
    pub admin: u16,
}

impl Drop for Envoy {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn spike_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..")
}

impl Envoy {
    pub async fn start(p: &Ports, workers: usize) -> Envoy {
        let tpl = std::fs::read_to_string(spike_dir().join("envoy/probe.yaml")).unwrap();
        let cfg = tpl
            .replace("{{ADMIN_PORT}}", &p.admin.to_string())
            .replace("{{MODULE_PORT}}", &p.module.to_string())
            .replace("{{PLAIN_PORT}}", &p.plain.to_string())
            .replace("{{UP_PORT}}", &p.up.to_string())
            .replace("{{BRIDGE_PORT}}", &p.bridge.to_string());
        let dir = std::env::temp_dir().join(format!("tpx-p13-{}", p.admin));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("envoy.yaml");
        std::fs::write(&path, cfg).unwrap();
        let bin = spike_dir().join("../p01-envoy/harness/target/envoy-v1.37.0");
        let child = Command::new(bin)
            .args(["-c", path.to_str().unwrap(), "--concurrency", &workers.to_string()])
            .args(["-l", "warning", "--base-id", &p.admin.to_string()])
            .args(["--log-path", dir.join("envoy.log").to_str().unwrap()])
            .env("ENVOY_DYNAMIC_MODULES_SEARCH_PATH", spike_dir().join("module/target/release"))
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(dir.join("stderr.log")).unwrap())
            .spawn()
            .expect("spawn envoy");
        eprintln!("envoy dir {dir:?}");
        let e = Envoy { child, admin: p.admin };
        let deadline = Instant::now() + Duration::from_secs(20);
        while e.get("/ready").await.trim() != "LIVE" {
            assert!(Instant::now() < deadline, "envoy not ready, see {dir:?}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        e
    }

    pub async fn get(&self, path: &str) -> String {
        let c = http1_client();
        let url = format!("http://127.0.0.1:{}{path}", self.admin);
        match tokio::time::timeout(Duration::from_secs(2), c.get(url.parse().unwrap())).await {
            Ok(Ok(r)) => {
                let b = r.into_body().collect().await.map(|b| b.to_bytes()).unwrap_or_default();
                String::from_utf8_lossy(&b).into_owned()
            }
            _ => String::new(),
        }
    }

    /// Envoy's heap, bytes allocated.
    pub async fn allocated(&self) -> u64 {
        let m = self.get("/memory").await;
        m.split("\"allocated\":")
            .nth(1)
            .and_then(|r| r.trim_start_matches([' ', '"']).split('"').next())
            .and_then(|n| n.parse().ok())
            .unwrap_or(0)
    }
}
