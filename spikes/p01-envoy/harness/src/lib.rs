//! Test fixtures for the P01 probes: a recording upstream (stands in for
//! turbopuffer regions and the capture bridge), a gRPC access-log receiver, and
//! an Envoy process running the probe module with `--concurrency 1`.
//!
//! Throwaway spike code. The production harness is P02's.

use std::collections::HashMap;
use std::convert::Infallible;
use std::net::{SocketAddr, TcpListener as StdListener};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::Bytes;
use envoy_types::pb::envoy::data::accesslog::v3::HttpAccessLogEntry;
use envoy_types::pb::envoy::service::accesslog::v3::access_log_service_server::{
    AccessLogService, AccessLogServiceServer,
};
use envoy_types::pb::envoy::service::accesslog::v3::stream_access_logs_message::LogEntries;
use envoy_types::pb::envoy::service::accesslog::v3::{
    StreamAccessLogsMessage, StreamAccessLogsResponse,
};
use futures::StreamExt;
use http_body_util::{BodyExt, Full, StreamBody};
use hyper::body::{Frame, Incoming};
use hyper::{Request, Response};
use hyper_util::rt::{TokioExecutor, TokioIo};
use sha2::{Digest, Sha256};

pub type BoxBody = http_body_util::combinators::BoxBody<Bytes, Infallible>;

/// Pick a free localhost port (bind, read, release).
pub fn free_port() -> u16 {
    StdListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

// ---------------------------------------------------------------- upstream

/// One request as an upstream saw it. The body is hashed while it streams in,
/// never held, so a 64 MiB body costs the upstream nothing.
#[derive(Clone, Debug)]
pub struct Recorded {
    pub upstream: String,
    pub method: String,
    pub path: String,
    pub version: String,
    pub headers: HashMap<String, String>,
    pub body_len: u64,
    pub body_sha256: String,
    pub body_head: Vec<u8>,
}

#[derive(Clone, Default)]
pub struct Log(Arc<Mutex<Vec<Recorded>>>);

impl Log {
    pub fn all(&self) -> Vec<Recorded> {
        self.0.lock().unwrap().clone()
    }
    pub fn clear(&self) {
        self.0.lock().unwrap().clear();
    }
    /// Wait until `pred` holds for some record (mirrors arrive asynchronously).
    pub async fn wait_for(&self, pred: impl Fn(&Recorded) -> bool) -> Option<Recorded> {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Some(r) = self.all().into_iter().find(|r| pred(r)) {
                return Some(r);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        None
    }
}

/// Start a recording upstream speaking HTTP/1.1 and h2c on `port`.
///
/// - any path: consume the body, record it, reply `200` with a small JSON echo
/// - `/stream?bytes=N&chunk=C&delay_ms=D`: reply with N bytes in C-byte chunks,
///   D ms apart, for the response pass-through probe
pub async fn start_upstream(name: &str, port: u16, log: Log) {
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", port)).await.unwrap();
    let name = name.to_string();
    tokio::spawn(async move {
        loop {
            let Ok((sock, _)) = listener.accept().await else { continue };
            let _ = sock.set_nodelay(true);
            let name = name.clone();
            let log = log.clone();
            tokio::spawn(async move {
                let svc = hyper::service::service_fn(move |req| {
                    let name = name.clone();
                    let log = log.clone();
                    async move { Ok::<_, Infallible>(handle(name, log, req).await) }
                });
                let _ = hyper_util::server::conn::auto::Builder::new(TokioExecutor::new())
                    .serve_connection(TokioIo::new(sock), svc)
                    .await;
            });
        }
    });
}

async fn handle(name: String, log: Log, req: Request<Incoming>) -> Response<BoxBody> {
    let method = req.method().to_string();
    let path = req.uri().path_and_query().map(|p| p.to_string()).unwrap_or_default();
    let version = format!("{:?}", req.version());
    let headers: HashMap<String, String> = req
        .headers()
        .iter()
        .map(|(k, v)| (k.to_string(), String::from_utf8_lossy(v.as_bytes()).into_owned()))
        .collect();
    let mut body = req.into_body();
    let mut hasher = Sha256::new();
    let mut len = 0u64;
    let mut head = Vec::new();
    while let Some(frame) = body.frame().await {
        let Ok(frame) = frame else { break };
        if let Some(data) = frame.data_ref() {
            len += data.len() as u64;
            if head.len() < 256 {
                let take = (256 - head.len()).min(data.len());
                head.extend_from_slice(&data[..take]);
            }
            hasher.update(data);
        }
    }
    let sha = hex::encode(hasher.finalize());
    log.0.lock().unwrap().push(Recorded {
        upstream: name.clone(),
        method,
        path: path.clone(),
        version,
        headers,
        body_len: len,
        body_sha256: sha.clone(),
        body_head: head,
    });
    if let Some(q) = path.strip_prefix("/stream?") {
        let p: HashMap<&str, u64> = q
            .split('&')
            .filter_map(|kv| kv.split_once('='))
            .filter_map(|(k, v)| v.parse().ok().map(|v| (k, v)))
            .collect();
        let total = p.get("bytes").copied().unwrap_or(1 << 20);
        let chunk = p.get("chunk").copied().unwrap_or(64 << 10).max(1);
        let delay = Duration::from_millis(p.get("delay_ms").copied().unwrap_or(0));
        let stream = futures::stream::unfold(0u64, move |sent| async move {
            if sent >= total {
                return None;
            }
            if sent > 0 && !delay.is_zero() {
                tokio::time::sleep(delay).await;
            }
            let n = chunk.min(total - sent);
            let frame = Frame::data(Bytes::from(vec![b'r'; n as usize]));
            Some((Ok::<_, Infallible>(frame), sent + n))
        });
        return Response::new(BodyExt::boxed(StreamBody::new(stream)));
    }
    let echo = serde_json::json!({ "upstream": name, "len": len, "sha256": sha }).to_string();
    Response::builder()
        .header("content-type", "application/json")
        .body(Full::new(Bytes::from(echo)).boxed())
        .unwrap()
}

// --------------------------------------------------------- access-log sink

#[derive(Clone, Default)]
pub struct AlsLog(Arc<Mutex<Vec<HttpAccessLogEntry>>>);

impl AlsLog {
    pub fn all(&self) -> Vec<HttpAccessLogEntry> {
        self.0.lock().unwrap().clone()
    }
    pub async fn wait_for(
        &self,
        pred: impl Fn(&HttpAccessLogEntry) -> bool,
    ) -> Option<HttpAccessLogEntry> {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Some(e) = self.all().into_iter().find(|e| pred(e)) {
                return Some(e);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        None
    }
}

struct Als(AlsLog);

#[tonic::async_trait]
impl AccessLogService for Als {
    async fn stream_access_logs(
        &self,
        request: tonic::Request<tonic::Streaming<StreamAccessLogsMessage>>,
    ) -> Result<tonic::Response<StreamAccessLogsResponse>, tonic::Status> {
        let mut stream = request.into_inner();
        while let Some(Ok(msg)) = stream.next().await {
            if let Some(LogEntries::HttpLogs(h)) = msg.log_entries {
                self.0 .0.lock().unwrap().extend(h.log_entry);
            }
        }
        Ok(tonic::Response::new(StreamAccessLogsResponse {}))
    }
}

pub async fn start_als(port: u16, log: AlsLog) {
    let addr: SocketAddr = ([127, 0, 0, 1], port).into();
    tokio::spawn(async move {
        tonic::transport::Server::builder()
            .add_service(AccessLogServiceServer::new(Als(log)))
            .serve(addr)
            .await
            .unwrap();
    });
}

// ------------------------------------------------------------------- envoy

pub struct Ports {
    pub admin: u16,
    pub module: u16,
    pub plain: u16,
    pub up_a: u16,
    pub up_b: u16,
    pub bridge: u16,
    pub als: u16,
}

pub struct Envoy {
    child: Child,
    /// Set when Envoy runs in the stock image (`ENVOY_DOCKER=1`) rather than
    /// as the binary copied out of it; `/proc` RSS is then unavailable.
    container: Option<String>,
    pub ports: Ports,
    pub log_path: PathBuf,
}

impl Drop for Envoy {
    fn drop(&mut self) {
        if let Some(name) = &self.container {
            let _ = Command::new("docker").args(["kill", name]).output();
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn spike_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf()
}

/// The stock Envoy binary. `ENVOY_BIN` if set, else copied once out of
/// `envoyproxy/envoy:v1.37.0` with Docker (so the probe runs the exact image
/// binary, natively, which lets the test read its RSS from `/proc`).
pub fn envoy_bin() -> PathBuf {
    if let Ok(p) = std::env::var("ENVOY_BIN") {
        return p.into();
    }
    let out = spike_dir().join("harness/target/envoy-v1.37.0");
    if !out.exists() {
        let id = Command::new("docker")
            .args(["create", "envoyproxy/envoy:v1.37.0"])
            .output()
            .expect("docker create");
        let id = String::from_utf8(id.stdout).unwrap().trim().to_string();
        let st = Command::new("docker")
            .args(["cp", &format!("{id}:/usr/local/bin/envoy"), out.to_str().unwrap()])
            .status()
            .unwrap();
        let _ = Command::new("docker").args(["rm", &id]).output();
        assert!(st.success(), "could not copy envoy out of the image");
    }
    out
}

fn module_dir() -> PathBuf {
    std::env::var("PROBE_MODULE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| spike_dir().join("module/target/release"))
}

impl Envoy {
    pub async fn start(ports: Ports) -> Envoy {
        let tpl = std::fs::read_to_string(spike_dir().join("envoy/probe.yaml")).unwrap();
        let cfg = tpl
            .replace("{{ADMIN_PORT}}", &ports.admin.to_string())
            .replace("{{MODULE_PORT}}", &ports.module.to_string())
            .replace("{{PLAIN_PORT}}", &ports.plain.to_string())
            .replace("{{UP_A_PORT}}", &ports.up_a.to_string())
            .replace("{{UP_B_PORT}}", &ports.up_b.to_string())
            .replace("{{BRIDGE_PORT}}", &ports.bridge.to_string())
            .replace("{{ALS_PORT}}", &ports.als.to_string());
        let dir = std::env::temp_dir().join(format!("tpx-p01-{}", ports.admin));
        std::fs::create_dir_all(&dir).unwrap();
        let cfg_path = dir.join("envoy.yaml");
        std::fs::write(&cfg_path, cfg).unwrap();
        let log_path = dir.join("envoy.log");
        let docker = std::env::var("ENVOY_DOCKER").is_ok_and(|v| v == "1");
        let (child, container) = if docker {
            // The stock image, unmodified, with the module mounted in.
            let name = format!("tpx-p01-envoy-{}", ports.admin);
            let child = Command::new("docker")
                .args(["run", "--rm", "--name", &name, "--network", "host"])
                .args(["-v", &format!("{}:/mod:ro", module_dir().display())])
                .args(["-v", &format!("{}:/cfg", dir.display())])
                .args(["-e", "ENVOY_DYNAMIC_MODULES_SEARCH_PATH=/mod"])
                .args(["envoyproxy/envoy:v1.37.0", "-c", "/cfg/envoy.yaml", "--concurrency", "1"])
                .args(["-l", "warning"])
                // The image's entrypoint drops to uid 101, which cannot write
                // into our temp dir, so the log goes to stderr instead.
                .stdout(Stdio::null())
                .stderr(std::fs::File::create(&log_path).unwrap())
                .spawn()
                .expect("docker run envoy");
            (child, Some(name))
        } else {
            let child = Command::new(envoy_bin())
                .args(["-c", cfg_path.to_str().unwrap(), "--concurrency", "1", "-l", "warning"])
                .args(["--log-path", log_path.to_str().unwrap()])
                .args(["--base-id", &ports.admin.to_string()])
                .env("ENVOY_DYNAMIC_MODULES_SEARCH_PATH", module_dir())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn envoy");
            (child, None)
        };
        let envoy = Envoy { child, container, ports, log_path };
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Ok(body) = envoy.admin("/ready").await {
                if body.trim() == "LIVE" {
                    break;
                }
            }
            assert!(Instant::now() < deadline, "envoy did not become ready; see {:?}", envoy.log_path);
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        envoy
    }

    /// Envoy's pid: the child itself, or the container's init process (the
    /// envoy binary) as seen from the host pid namespace.
    pub fn pid(&self) -> u32 {
        match &self.container {
            None => self.child.id(),
            Some(name) => Command::new("docker")
                .args(["inspect", "-f", "{{.State.Pid}}", name])
                .output()
                .ok()
                .and_then(|o| String::from_utf8(o.stdout).ok())
                .and_then(|s| s.trim().parse().ok())
                .unwrap_or(0),
        }
    }

    /// True when Envoy's RSS can be read from this host's `/proc`.
    pub fn has_rss(&self) -> bool {
        std::fs::metadata(format!("/proc/{}/status", self.pid())).is_ok() && self.pid() != 0
    }

    /// Resident set size in KiB, from `/proc`.
    pub fn rss_kib(&self) -> u64 {
        let s = std::fs::read_to_string(format!("/proc/{}/status", self.pid())).unwrap_or_default();
        s.lines()
            .find(|l| l.starts_with("VmRSS:"))
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|v| v.parse().ok())
            .unwrap_or(0)
    }

    pub async fn admin(&self, path: &str) -> Result<String, String> {
        let client = http1_client();
        let uri = format!("http://127.0.0.1:{}{}", self.ports.admin, path);
        let resp = client
            .get(uri.parse().unwrap())
            .await
            .map_err(|e| e.to_string())?;
        let body = resp.into_body().collect().await.map_err(|e| e.to_string())?;
        Ok(String::from_utf8_lossy(&body.to_bytes()).into_owned())
    }
}

/// Everything a probe needs: two region upstreams, the bridge, the ALS sink
/// and Envoy in front of them.
pub struct Fixture {
    pub envoy: Envoy,
    pub upstreams: Log,
    pub bridge: Log,
    pub als: AlsLog,
}

impl Fixture {
    pub async fn start() -> Fixture {
        let ports = Ports {
            admin: free_port(),
            module: free_port(),
            plain: free_port(),
            up_a: free_port(),
            up_b: free_port(),
            bridge: free_port(),
            als: free_port(),
        };
        let upstreams = Log::default();
        let bridge = Log::default();
        let als = AlsLog::default();
        start_upstream("a", ports.up_a, upstreams.clone()).await;
        start_upstream("b", ports.up_b, upstreams.clone()).await;
        start_upstream("bridge", ports.bridge, bridge.clone()).await;
        start_als(ports.als, als.clone()).await;
        let envoy = Envoy::start(ports).await;
        Fixture { envoy, upstreams, bridge, als }
    }

    pub fn module_url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{}", self.envoy.ports.module, path)
    }
}

// ------------------------------------------------------------------ client

pub type Client = hyper_util::client::legacy::Client<
    hyper_util::client::legacy::connect::HttpConnector,
    BoxBody,
>;

pub fn http1_client() -> Client {
    let mut conn = hyper_util::client::legacy::connect::HttpConnector::new();
    conn.set_nodelay(true);
    hyper_util::client::legacy::Client::builder(TokioExecutor::new())
        .pool_max_idle_per_host(256)
        .build(conn)
}

pub fn empty() -> BoxBody {
    Full::new(Bytes::new()).boxed()
}

pub fn full(b: impl Into<Bytes>) -> BoxBody {
    Full::new(b.into()).boxed()
}

/// Send a request and read the whole response. Returns (status, headers, body).
pub async fn send(
    client: &Client,
    method: &str,
    url: &str,
    headers: &[(&str, &str)],
    body: BoxBody,
) -> (u16, hyper::HeaderMap, Bytes) {
    let mut b = Request::builder().method(method).uri(url);
    for (k, v) in headers {
        b = b.header(*k, *v);
    }
    let resp = client.request(b.body(body).unwrap()).await.expect("request");
    let status = resp.status().as_u16();
    let h = resp.headers().clone();
    let body = resp.into_body().collect().await.expect("body").to_bytes();
    (status, h, body)
}
