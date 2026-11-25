//! The `docs` Docker tier (P12-AC5): every Envoy config the user guide
//! links under `deploy/` loads, unchanged, in Envoy and serves a request.
//! The configs name real turbopuffer hosts over TLS, so a TLS front answers
//! under each host's name with a certificate from a CA made for the run,
//! and that CA is mounted as Envoy's CA bundle. Run by `cargo xtask e2e
//! docs`.

// Helpers outside test bodies may unwrap too: a failure is a failed test.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod stack;

use std::path::{Path, PathBuf};

use serde_json::json;
use stack::CLIENT_TOKEN;
use tpx_testkit::services::{
    EXTPROC_SOCKET, envoy, extproc, extproc_envoy, mock_resolver, mock_tpuf, module_envoy,
};
use tpx_testkit::{Network, Running, start};

const ROOT: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
/// Where the deploy configs expect the key the resolver's `secret_ref`
/// names, and the CA bundle.
const KEY_REF: &str = "tpuf-prod";
const KEY_FILE: &str = "/etc/tpx/keys/tpuf-prod";
const CA_BUNDLE: &str = "/etc/ssl/certs/ca-certificates.crt";
const EXTPROC_CONFIG: &str = "deploy/extproc/config.json";
/// Configs the guide links that tier 1 loads instead: their own crate
/// parses each (`the_guide_*` tests).
const LOADED_IN_TIER_1: &[&str] = &[
    EXTPROC_CONFIG,
    "deploy/bridge/config.json",
    "deploy/replay/job.json",
];

/// A path's extension.
fn ext(p: &str) -> Option<&str> {
    Path::new(p).extension().and_then(|e| e.to_str())
}

/// Every `deploy/...` path linked from `docs/guide/`.
fn guide_links() -> Vec<String> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(Path::new(ROOT).join("docs/guide")).unwrap() {
        let text = std::fs::read_to_string(e.unwrap().path()).unwrap();
        for (i, _) in text.match_indices("deploy/") {
            let rest = &text[i..];
            let end = rest
                .find(|c: char| matches!(c, ')' | ']' | '`') || c.is_whitespace())
                .unwrap_or(rest.len());
            let p = rest[..end].trim_end_matches(['.', ',']);
            if matches!(ext(p), Some("yaml" | "json")) && !out.iter().any(|o| o == p) {
                out.push(p.to_owned());
            }
        }
    }
    out.sort();
    out
}

/// The `sni:` hosts an Envoy config sends to.
fn tls_hosts(yaml: &str) -> Vec<String> {
    yaml.lines()
        .filter_map(|l| l.trim().strip_prefix("sni: "))
        .map(|h| h.trim().to_owned())
        .collect()
}

fn openssl(dir: &Path, args: &[&str]) {
    let out = std::process::Command::new("openssl")
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "openssl {args:?}: {out:?}");
}

/// `openssl req` for a new P-256 key in `key`, with `extra` arguments.
fn new_key(dir: &Path, key: &str, extra: &[&str]) {
    let mut args = vec![
        "req",
        "-newkey",
        "ec",
        "-pkeyopt",
        "ec_paramgen_curve:P-256",
        "-nodes",
        "-keyout",
        key,
    ];
    args.extend_from_slice(extra);
    openssl(dir, &args);
}

/// A CA and a server certificate for `hosts`: `(ca.pem, cert.pem, key.pem)`.
fn certificates(hosts: &[String]) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let ca = [
        "-x509",
        "-out",
        "ca.pem",
        "-days",
        "1",
        "-subj",
        "/CN=tpx docs CA",
    ];
    new_key(d, "ca.key", &ca);
    new_key(
        d,
        "key.pem",
        &["-out", "req.csr", "-subj", "/CN=turbopuffer"],
    );
    let san: Vec<String> = hosts.iter().map(|h| format!("DNS:{h}")).collect();
    std::fs::write(
        d.join("ext.cnf"),
        format!("subjectAltName={}\n", san.join(",")),
    )
    .unwrap();
    openssl(
        d,
        &[
            "x509",
            "-req",
            "-in",
            "req.csr",
            "-CA",
            "ca.pem",
            "-CAkey",
            "ca.key",
            "-CAcreateserial",
            "-out",
            "cert.pem",
            "-days",
            "1",
            "-extfile",
            "ext.cnf",
        ],
    );
    let read = |f: &str| std::fs::read(d.join(f)).unwrap();
    (read("ca.pem"), read("cert.pem"), read("key.pem"))
}

/// Stock Envoy terminating TLS on 443 (HTTP/2 or 1.1) for `hosts`, in front
/// of the mock.
fn tls_front(hosts: &[String], mock: &str, cert: &[u8], key: &[u8]) -> tpx_testkit::Service {
    let (mh, mp) = mock.split_once(':').unwrap();
    let bootstrap = format!(
        r"admin:
  address: {{ socket_address: {{ address: 0.0.0.0, port_value: 9901 }} }}
static_resources:
  listeners:
  - name: tls
    address: {{ socket_address: {{ address: 0.0.0.0, port_value: 443 }} }}
    filter_chains:
    - transport_socket:
        name: envoy.transport_sockets.tls
        typed_config:
          '@type': type.googleapis.com/envoy.extensions.transport_sockets.tls.v3.DownstreamTlsContext
          common_tls_context:
            alpn_protocols: [h2, http/1.1]
            tls_certificates:
            - certificate_chain: {{ filename: /etc/envoy/front-cert.pem }}
              private_key: {{ filename: /etc/envoy/front-key.pem }}
      filters:
      - name: envoy.filters.network.http_connection_manager
        typed_config:
          '@type': type.googleapis.com/envoy.extensions.filters.network.http_connection_manager.v3.HttpConnectionManager
          stat_prefix: front
          codec_type: AUTO
          route_config:
            virtual_hosts:
            - name: all
              domains: ['*']
              routes:
              - match: {{ prefix: / }}
                route: {{ cluster: mock }}
          http_filters:
          - name: envoy.filters.http.router
            typed_config:
              '@type': type.googleapis.com/envoy.extensions.filters.http.router.v3.Router
  clusters:
  - name: mock
    type: STRICT_DNS
    load_assignment:
      cluster_name: mock
      endpoints:
      - lb_endpoints:
        - endpoint: {{ address: {{ socket_address: {{ address: {mh}, port_value: {mp} }} }} }}
"
    );
    let mut s = envoy(&bootstrap, 443, None)
        .with_alias("front")
        .with_file("/etc/envoy/front-cert.pem", cert)
        .with_file("/etc/envoy/front-key.pem", key);
    for h in hosts {
        s = s.with_dns_name(h);
    }
    s
}

/// Load `file` in Envoy and send one query per region it names.
async fn serve(file: &str) {
    let path = PathBuf::from(ROOT).join(file);
    let yaml = std::fs::read_to_string(&path).unwrap();
    let hosts = tls_hosts(&yaml);
    assert!(!hosts.is_empty(), "{file} sends to no TLS host");
    let (ca, cert, key) = certificates(&hosts);
    let test = Path::new(file)
        .file_stem()
        .unwrap()
        .to_string_lossy()
        .replace('.', "-");
    let net = Network::create(&format!("docs-{test}")).await.unwrap();
    let mock = start(mock_tpuf(), &net).await.unwrap();
    let _front = start(tls_front(&hosts, &mock.internal_addr(), &cert, &key), &net)
        .await
        .unwrap();
    let _resolver = start(mock_resolver(), &net).await.unwrap();
    let extproc_svc: Option<Running>;
    let svc = if yaml.contains(EXTPROC_SOCKET) {
        let config = std::fs::read_to_string(Path::new(ROOT).join(EXTPROC_CONFIG)).unwrap();
        let x = extproc(&config).with_file(KEY_FILE, b"tpuf-docs-key");
        extproc_svc = Some(start(x, &net).await.unwrap());
        extproc_envoy(&yaml, 10000)
    } else {
        extproc_svc = None;
        module_envoy(&yaml, 10000, stack::IMAGE).with_file(KEY_FILE, b"tpuf-docs-key")
    };
    let envoy = start(svc.with_file(CA_BUNDLE, &ca), &net).await.unwrap();
    for host in &hosts {
        query_through(file, host, &envoy, &mock).await;
    }
    drop(extproc_svc);
}

/// One query through `envoy` for `host`'s region, which must reach the mock
/// under the tenant's physical namespace.
async fn query_through(file: &str, host: &str, envoy: &Running, mock: &Running) {
    let base = envoy.url().await.unwrap();
    let region = host.split('.').next().unwrap();
    let tenant = format!("ref-{KEY_REF}--region-{region}--acme");
    let r = reqwest::Client::new()
        .post(format!("{base}/v2/namespaces/orders/query"))
        .bearer_auth(CLIENT_TOKEN)
        .header("x-tenant", &tenant)
        .json(&json!({"rank_by": ["id", "asc"], "top_k": 1}))
        .send()
        .await
        .unwrap();
    let status = r.status().as_u16();
    let body = r.text().await.unwrap();
    let logs = envoy.logs().await.unwrap_or_default();
    // The mock holds no namespace: its 404 `namespace not found` means the
    // request was routed through the front to it.
    assert_eq!(
        status, 404,
        "{file} via {host}: {body}\n--- envoy ---\n{logs}"
    );
    let seen = mock.url().await.unwrap();
    let rec: serde_json::Value = reqwest::get(format!("{seen}/_mock/requests"))
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let want = format!("/v2/namespaces/t_{tenant}__orders/query");
    assert!(
        rec.to_string().contains(&want),
        "{file}: {want} not in {rec}"
    );
}

/// P12-AC5: every config the guide links is exercised: Envoy configs here,
/// the rest by their own crate's tier 1 test.
#[tokio::test]
#[ignore = "docker: cargo xtask e2e docs"]
async fn p12_ac5_every_guide_config_loads_in_envoy_and_serves_a_request() {
    let links = guide_links();
    assert!(links.iter().any(|l| ext(l) == Some("yaml")), "{links:?}");
    for l in &links {
        assert!(
            Path::new(ROOT).join(l).is_file(),
            "the guide links {l}, which is missing"
        );
        if l.starts_with("deploy/envoy/") {
            serve(l).await;
        } else {
            assert!(
                LOADED_IN_TIER_1.contains(&l.as_str()),
                "{l} is linked but nothing loads it"
            );
        }
    }
}
