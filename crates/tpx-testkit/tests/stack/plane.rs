//! The Envoy service for a backend, in front of the stack's mock and
//! minifugu, with the ext_proc service it needs.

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
