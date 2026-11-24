//! The P07 stack: minifugu (region `local`), the mock (region `b`), the mock
//! resolver, and the module image on one worker in front of them. Shared
//! by the `read`, `perf`, `write` and `isolation` Docker tiers.
//!
//! `TPX_BACKEND=extproc` (what `cargo xtask e2e --backend extproc` sets)
//! runs the same tests against the ext_proc stack instead: stock Envoy with
//! the ext_proc filter, and `tpx-extproc` beside it on the shared volume,
//! holding the key file and the same filter config (P11).

#![allow(dead_code, unreachable_pub)]
// Test helpers: a failed setup step is a failed test, as in a `#[test]`
// body, which clippy.toml already lets unwrap.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

pub mod capture;
pub mod prove;
pub mod replay;
pub mod scale;
pub mod writes;

use capture::{NOCAPTURE_PORT, capture_services};

use reqwest::Method;
use serde_json::Value;
use tpx_testkit::envoy::{
    Capture, ExtProcBootstrap, ModuleBootstrap, RegionCluster, extproc_bootstrap, module_bootstrap,
};
use tpx_testkit::services::{
    EXTPROC_METRICS_PORT, EXTPROC_SOCKET, extproc, extproc_envoy, minifugu, mock_resolver,
    mock_tpuf, module_envoy,
};
use tpx_testkit::{Network, Running, TpufClient, start};

/// The key the module reads from the mounted credential file.
pub const UPSTREAM_KEY: &str = "tpuf-upstream-key-7f3a";
/// What the client sends the proxy: it must never go upstream.
pub const CLIENT_TOKEN: &str = "client-token-91c2";
/// Where the credential file is mounted.
pub const KEY_FILE: &str = "/etc/envoy/tpuf-local.key";
/// The module image.
pub const IMAGE: &str = "tpx-module:dev";

/// Which backend runs the brain.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    /// The dynamic module inside Envoy.
    Module,
    /// `tpx-extproc` behind Envoy's ext_proc filter.
    ExtProc,
}

impl Backend {
    /// `TPX_BACKEND`: `extproc`, or the module when unset or `module`.
    pub fn from_env() -> Self {
        match std::env::var("TPX_BACKEND").as_deref() {
            Ok("extproc") => Self::ExtProc,
            Ok("module") | Err(_) => Self::Module,
            Ok(other) => panic!("TPX_BACKEND={other:?}: expected module or extproc"),
        }
    }
}

/// How long the ext_proc filter waits for each answer: above the stack's
/// 1 s resolver deadline.
pub const MESSAGE_TIMEOUT_MS: u64 = 3_000;

/// One running stack. Fields drop in order, so the network goes last.
pub struct Stack {
    pub backend: Backend,
    pub envoy: Running,
    /// The ext_proc service, on that backend.
    pub extproc: Option<Running>,
    /// With capture: the bridge and its broker.
    pub bridge: Option<Running>,
    pub redpanda: Option<Running>,
    pub resolver: Running,
    pub mock: Running,
    pub minifugu: Running,
    /// The module listener, from the host.
    pub proxy: String,
    /// The router-only listener to the mock, if asked for.
    pub plain: Option<String>,
    /// With capture: the module listener that does not capture, from the
    /// host.
    pub nocapture: Option<String>,
    pub admin: String,
    pub http: reqwest::Client,
    net: Network,
}

/// Start the stack on the backend `TPX_BACKEND` names. `plain` adds the
/// router-only listener (to the mock).
pub async fn up(test: &str, plain: bool) -> Stack {
    up_with(Backend::from_env(), test, plain).await
}

/// Start the stack on `backend`.
pub async fn up_with(backend: Backend, test: &str, plain: bool) -> Stack {
    up_configured(backend, test, plain, true, None, &[]).await
}

async fn url_if(envoy: &Running, port: u16, wanted: bool) -> Option<String> {
    if wanted {
        Some(envoy.url_on(port).await.unwrap())
    } else {
        None
    }
}

/// Start the stack on the `TPX_BACKEND` backend with the decision header
/// off, as a deploy runs by default: on ext_proc the header costs a second
/// round trip per request, so latency is measured without it.
pub async fn up_for_latency(test: &str, plain: bool) -> Stack {
    up_configured(Backend::from_env(), test, plain, false, None, &[]).await
}

async fn up_configured(
    backend: Backend,
    test: &str,
    plain: bool,
    decision: bool,
    capture: Option<Value>,
    envoy_args: &[&str],
) -> Stack {
    let net = Network::create(test).await.unwrap();
    let mock = start(mock_tpuf(), &net).await.unwrap();
    let minifugu = start(minifugu(), &net).await.unwrap();
    let resolver = start(mock_resolver(), &net).await.unwrap();
    let (redpanda, bridge) = match capture {
        Some(config) => {
            let (rp, b) = capture_services(&net, config).await;
            (Some(rp), Some(b))
        }
        None => (None, None),
    };
    let mirror = bridge.as_ref().map(Running::internal_addr);
    let (mut svc, extproc) = envoy_for(
        backend,
        &net,
        (&mock, &minifugu),
        plain,
        decision,
        mirror.as_deref(),
    )
    .await;
    svc.cmd.extend(envoy_args.iter().map(|&a| a.to_owned()));
    if plain {
        svc.extra_ports.push(10001);
    }
    if bridge.is_some() {
        svc.extra_ports.push(NOCAPTURE_PORT);
    }
    let envoy = start(svc, &net).await.unwrap();
    let proxy = envoy.url().await.unwrap();
    let admin = envoy
        .url_on(tpx_testkit::services::ENVOY_ADMIN_PORT)
        .await
        .unwrap();
    let plain = url_if(&envoy, 10001, plain).await;
    let nocapture = url_if(&envoy, NOCAPTURE_PORT, bridge.is_some()).await;
    Stack {
        backend,
        envoy,
        extproc,
        bridge,
        redpanda,
        resolver,
        mock,
        minifugu,
        proxy,
        plain,
        nocapture,
        admin,
        http: reqwest::Client::new(),
        net,
    }
}

/// Envoy's service in front of the mock (region `b`) and minifugu (region
/// `local`), with the stack's filter config.
async fn envoy_for(
    backend: Backend,
    net: &Network,
    (mock, minifugu): (&Running, &Running),
    plain: bool,
    decision: bool,
    mirror: Option<&str>,
) -> (tpx_testkit::Service, Option<Running>) {
    let (mock_addr, mf_addr) = (mock.internal_addr(), minifugu.internal_addr());
    let regions = [
        RegionCluster {
            name: "local",
            upstream: &mf_addr,
            tls_sni: None,
        },
        RegionCluster {
            name: "b",
            upstream: &mock_addr,
            tls_sni: None,
        },
    ];
    let config = format!(
        r#"{{"resolver_socket":"/run/tpx/resolver.sock","resolver_deadline_ms":1000,"decision_header":{decision},"credential_files":{{"tpuf-local":"{KEY_FILE}"}}}}"#
    );
    let plain_to = plain.then_some((10001, mock_addr.as_str()));
    data_plane(backend, net, &regions, &config, plain_to, mirror).await
}

/// The Envoy service for `backend`, and the ext_proc service it needs,
/// already started. With `mirror` (the bridge's `host:9090`, its access log
/// on 9091), the module captures.
async fn data_plane(
    backend: Backend,
    net: &Network,
    regions: &[RegionCluster<'_>],
    config: &str,
    plain_to: Option<(u16, &str)>,
    mirror: Option<&str>,
) -> (tpx_testkit::Service, Option<Running>) {
    let als = mirror.map(|m| m.replace(":9090", ":9091"));
    match backend {
        Backend::Module => {
            let bootstrap = module_bootstrap(&ModuleBootstrap {
                listen_port: 10000,
                plain: plain_to,
                regions,
                filter_config: config,
                capture: mirror.zip(als.as_deref()).map(|(m, a)| Capture {
                    mirror: m,
                    access_log: a,
                    compare_port: Some(NOCAPTURE_PORT),
                }),
            })
            .unwrap();
            let svc =
                module_envoy(&bootstrap, 10000, IMAGE).with_file(KEY_FILE, UPSTREAM_KEY.as_bytes());
            (svc, None)
        }
        Backend::ExtProc => {
            assert!(mirror.is_none(), "the ext_proc backend does not capture");
            // The service reads the key file, and its socket must exist
            // before Envoy connects.
            let x = extproc(config).with_file(KEY_FILE, UPSTREAM_KEY.as_bytes());
            let x = start(x, net).await.unwrap();
            let bootstrap = extproc_bootstrap(&ExtProcBootstrap {
                listen_port: 10000,
                plain: plain_to,
                regions,
                socket: EXTPROC_SOCKET,
                message_timeout_ms: MESSAGE_TIMEOUT_MS,
            })
            .unwrap();
            (extproc_envoy(&bootstrap, 10000), Some(x))
        }
    }
}

/// A reply through the proxy.
#[derive(Debug)]
pub struct Got {
    pub status: u16,
    pub headers: reqwest::header::HeaderMap,
    pub body: Value,
}

impl Stack {
    /// Upstream clients that bypass the proxy, to seed and inspect.
    pub async fn direct_minifugu(&self) -> TpufClient {
        TpufClient::new(&self.minifugu.url().await.unwrap(), "seed").unwrap()
    }

    pub async fn direct_mock(&self) -> TpufClient {
        TpufClient::new(&self.mock.url().await.unwrap(), "seed").unwrap()
    }

    /// Send through the proxy as `tenant` with the client token.
    pub async fn call(
        &self,
        method: &str,
        path: &str,
        tenant: Option<&str>,
        body: Option<&Value>,
    ) -> Got {
        let mut r = self
            .http
            .request(
                Method::from_bytes(method.as_bytes()).unwrap(),
                format!("{}{path}", self.proxy),
            )
            .bearer_auth(CLIENT_TOKEN);
        if let Some(t) = tenant {
            r = r.header("x-tenant", t);
        }
        if let Some(b) = body {
            r = r.json(b);
        }
        let resp = match r.send().await {
            Ok(resp) => resp,
            Err(e) => {
                let logs = self.envoy.logs().await.unwrap_or_default();
                panic!("{method} {path}: {e}\n--- envoy ---\n{logs}");
            }
        };
        let status = resp.status().as_u16();
        let headers = resp.headers().clone();
        let bytes = resp.bytes().await.unwrap();
        let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        Got {
            status,
            headers,
            body,
        }
    }

    /// Send `body` as it is, through `base` (the proxy unless a test means
    /// to bypass it), as `tenant`, with extra `headers`.
    pub async fn send_raw(
        &self,
        base: &str,
        path: &str,
        tenant: Option<&str>,
        headers: &[(&str, &str)],
        body: Vec<u8>,
    ) -> Got {
        let mut r = self
            .http
            .post(format!("{base}{path}"))
            .bearer_auth(CLIENT_TOKEN)
            .header("content-type", "application/json");
        if let Some(t) = tenant {
            r = r.header("x-tenant", t);
        }
        for (n, v) in headers {
            r = r.header(*n, *v);
        }
        let resp = r.body(body).send().await.unwrap();
        let status = resp.status().as_u16();
        let headers = resp.headers().clone();
        let bytes = resp.bytes().await.unwrap();
        Got {
            status,
            headers,
            body: serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        }
    }

    /// The mock's recording, oldest first.
    pub async fn recorded(&self) -> Vec<Value> {
        self.direct_mock().await.mock_requests().await.unwrap()
    }

    /// Resolves the mock resolver has answered.
    pub async fn resolver_calls(&self) -> u64 {
        let url = format!("{}/_mock/calls", self.resolver.url().await.unwrap());
        let v: Value = reqwest::get(url).await.unwrap().json().await.unwrap();
        v["calls"].as_u64().unwrap()
    }

    /// `allocated` from Envoy's `/memory`, in bytes.
    pub async fn envoy_allocated(&self) -> u64 {
        let v: Value = reqwest::get(format!("{}/memory", self.admin))
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        v["allocated"].as_str().unwrap().parse().unwrap()
    }

    /// The brain's metrics in Prometheus form: Envoy's stats for the
    /// module, the service's side port for ext_proc.
    pub async fn prometheus(&self) -> String {
        let url = match &self.extproc {
            None => format!("{}/stats/prometheus", self.admin),
            Some(x) => format!("{}/metrics", x.url_on(EXTPROC_METRICS_PORT).await.unwrap()),
        };
        reqwest::get(url).await.unwrap().text().await.unwrap()
    }

    /// Every log the brain could write to: Envoy's, and the service's on
    /// the ext_proc backend.
    pub async fn brain_logs(&self) -> String {
        let mut logs = self.envoy.logs().await.unwrap();
        if let Some(x) = &self.extproc {
            logs.push_str(&x.logs().await.unwrap());
        }
        logs
    }
}

/// The `error` code of a turbopuffer-shaped error body.
pub fn code(body: &Value) -> &str {
    body["error"]
        .as_str()
        .and_then(|e| e.split(':').next())
        .unwrap_or("")
}
