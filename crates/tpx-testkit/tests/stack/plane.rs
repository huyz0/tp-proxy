//! The Envoy service for a backend, in front of the stack's mock and
//! minifugu, with the ext_proc service it needs.

use serde_json::Value;
use tpx_testkit::envoy::{
    Capture, ExtProcBootstrap, ModuleBootstrap, RegionCluster, extproc_bootstrap, module_bootstrap,
};
use tpx_testkit::services::{EXTPROC_SOCKET, extproc, extproc_envoy, module_envoy};
use tpx_testkit::{Network, Running, start};

use super::capture::NOCAPTURE_PORT;
use super::{Backend, IMAGE, KEY_FILE, MESSAGE_TIMEOUT_MS, UPSTREAM_KEY};

/// Envoy's service in front of the mock (region `b`) and minifugu (region
/// `local`), with the stack's filter config.
pub async fn envoy_for(
    backend: Backend,
    net: &Network,
    (mock, minifugu): (&Running, &Running),
    plain: bool,
    decision: bool,
    mirror: Option<&str>,
    extra: Option<&Value>,
) -> Plane {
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
    let config = match extra {
        None => config,
        Some(extra) => {
            let mut c: Value = serde_json::from_str(&config).unwrap();
            for (k, v) in extra.as_object().unwrap() {
                c[k] = v.clone();
            }
            c.to_string()
        }
    };
    let plain_to = plain.then_some((10001, mock_addr.as_str()));
    data_plane(backend, net, &regions, &config, plain_to, mirror).await
}

/// Envoy's service, not started; on ext_proc, its service, started, and
/// with capture the second service the leg without capture reaches.
pub type Plane = (tpx_testkit::Service, Option<Running>, Option<Running>);

/// Where the ext_proc leg without capture listens, beside [`EXTPROC_SOCKET`].
const NOCAPTURE_SOCKET: &str = "/run/tpx/nocapture.sock";

/// The Envoy service for `backend`, and the ext_proc services it needs,
/// already started. With `mirror` (the bridge's `host:9090`), the module
/// captures on streams to it (ADR 0031), and the ext_proc service on its
/// own connection to it (ADR 0037); [`NOCAPTURE_PORT`] does not.
async fn data_plane(
    backend: Backend,
    net: &Network,
    regions: &[RegionCluster<'_>],
    config: &str,
    plain_to: Option<(u16, &str)>,
    mirror: Option<&str>,
) -> Plane {
    match backend {
        Backend::Module => {
            let bootstrap = module_bootstrap(&ModuleBootstrap {
                listen_port: 10000,
                plain: plain_to,
                regions,
                filter_config: config,
                capture: mirror.map(|m| Capture {
                    bridge: m,
                    filter: "{}",
                    compare_port: Some(NOCAPTURE_PORT),
                }),
            })
            .unwrap();
            let svc =
                module_envoy(&bootstrap, 10000, IMAGE).with_file(KEY_FILE, UPSTREAM_KEY.as_bytes());
            (svc, None, None)
        }
        Backend::ExtProc => {
            // The service reads the key file, and its socket must exist
            // before Envoy connects.
            let service =
                |config: &str| extproc(config).with_file(KEY_FILE, UPSTREAM_KEY.as_bytes());
            let (x, compare) = match mirror {
                None => (service(config), None),
                Some(m) => {
                    let mut c: Value = serde_json::from_str(config).unwrap();
                    c["capture"] = serde_json::json!({"cluster": "tpx_bridge"});
                    let mut x = service(&c.to_string());
                    x.cmd.extend(["--bridge".to_owned(), m.to_owned()]);
                    let mut n = service(config);
                    n.alias = "extproc-nocapture".into();
                    for a in &mut n.cmd {
                        if a == EXTPROC_SOCKET {
                            NOCAPTURE_SOCKET.clone_into(a);
                        }
                    }
                    (x, Some(start(n, net).await.unwrap()))
                }
            };
            let x = start(x, net).await.unwrap();
            let bootstrap = extproc_bootstrap(&ExtProcBootstrap {
                listen_port: 10000,
                plain: plain_to,
                regions,
                socket: EXTPROC_SOCKET,
                message_timeout_ms: MESSAGE_TIMEOUT_MS,
                compare: compare.as_ref().map(|_| (NOCAPTURE_PORT, NOCAPTURE_SOCKET)),
                capture: compare.is_some(),
            })
            .unwrap();
            (extproc_envoy(&bootstrap, 10000), Some(x), compare)
        }
    }
}
