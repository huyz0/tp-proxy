//! The P07 stack: minifugu (region `local`), the mock (region `b`), the mock
//! resolver, and the module image on one worker in front of them. Shared
//! by the `read` and `perf` Docker tiers.

#![allow(dead_code, unreachable_pub)]
// Test helpers: a failed setup step is a failed test, as in a `#[test]`
// body, which clippy.toml already lets unwrap.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

pub mod writes;

use reqwest::Method;
use serde_json::Value;
use tpx_testkit::envoy::{ModuleBootstrap, RegionCluster, module_bootstrap};
use tpx_testkit::services::{minifugu, mock_resolver, mock_tpuf, module_envoy};
use tpx_testkit::{Network, Running, TpufClient, start};

/// The key the module reads from the mounted credential file.
pub const UPSTREAM_KEY: &str = "tpuf-upstream-key-7f3a";
/// What the client sends the proxy: it must never go upstream.
pub const CLIENT_TOKEN: &str = "client-token-91c2";
/// Where the credential file is mounted.
pub const KEY_FILE: &str = "/etc/envoy/tpuf-local.key";
/// The module image.
pub const IMAGE: &str = "tpx-module:dev";

/// One running stack. Fields drop in order, so the network goes last.
pub struct Stack {
    pub envoy: Running,
    pub resolver: Running,
    pub mock: Running,
    pub minifugu: Running,
    /// The module listener, from the host.
    pub proxy: String,
    /// The router-only listener to the mock, if asked for.
    pub plain: Option<String>,
    pub admin: String,
    pub http: reqwest::Client,
    net: Network,
}

/// Start the stack. `plain` adds the router-only listener (to the mock).
pub async fn up(test: &str, plain: bool) -> Stack {
    let net = Network::create(test).await.unwrap();
    let mock = start(mock_tpuf(), &net).await.unwrap();
    let minifugu = start(minifugu(), &net).await.unwrap();
    let resolver = start(mock_resolver(), &net).await.unwrap();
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
        r#"{{"resolver_socket":"/run/tpx/resolver.sock","resolver_deadline_ms":1000,"decision_header":true,"credential_files":{{"tpuf-local":"{KEY_FILE}"}}}}"#
    );
    let bootstrap = module_bootstrap(&ModuleBootstrap {
        listen_port: 10000,
        plain: plain.then_some((10001, mock_addr.as_str())),
        regions: &regions,
        filter_config: &config,
    })
    .unwrap();
    let mut svc =
        module_envoy(&bootstrap, 10000, IMAGE).with_file(KEY_FILE, UPSTREAM_KEY.as_bytes());
    if plain {
        svc.extra_ports.push(10001);
    }
    let envoy = start(svc, &net).await.unwrap();
    let proxy = envoy.url().await.unwrap();
    let admin = envoy
        .url_on(tpx_testkit::services::ENVOY_ADMIN_PORT)
        .await
        .unwrap();
    let plain = if plain {
        Some(envoy.url_on(10001).await.unwrap())
    } else {
        None
    };
    Stack {
        envoy,
        resolver,
        mock,
        minifugu,
        proxy,
        plain,
        admin,
        http: reqwest::Client::new(),
        net,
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

    /// Envoy's stats in Prometheus form.
    pub async fn prometheus(&self) -> String {
        reqwest::get(format!("{}/stats/prometheus", self.admin))
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
    }
}

/// The `error` code of a turbopuffer-shaped error body.
pub fn code(body: &Value) -> &str {
    body["error"]
        .as_str()
        .and_then(|e| e.split(':').next())
        .unwrap_or("")
}
