//! Envoy bootstraps for tests. P02 needs only a plain proxy in front of a test
//! upstream; P07 adds the module's filter chain ([`module_bootstrap`]), which
//! also generates `deploy/envoy/module.yaml`, and P11 the ext_proc stack's
//! ([`extproc_bootstrap`], `deploy/envoy/extproc.yaml`).

use crate::services::ENVOY_ADMIN_PORT;

pub use crate::deploy_yaml::{DEPLOY_ONE_REGION_HEADER, ONE_REGION, deploy_one_region_bootstrap};
pub use crate::extproc_yaml::{
    ALLOWED_MODES, BASE_MODE, DEPLOY_EXTPROC_HEADER, DEPLOY_MESSAGE_TIMEOUT_MS,
    EXTPROC_CREDENTIAL_HEADER, ExtProcBootstrap, MAX_MESSAGE_TIMEOUT_SECS,
    deploy_extproc_bootstrap, extproc_bootstrap,
};
pub use crate::module_yaml::{
    BRIDGE_CLUSTER, Capture, DEPLOY_CAPTURE, DEPLOY_FILTER_CONFIG, DEPLOY_HEADER, DEPLOY_REGIONS,
    ModuleBootstrap, NO_REGION_BODY, RegionCluster, deploy_bootstrap, module_bootstrap,
};
pub use crate::yaml_limits::{
    ACCESS_LOG, ACCESS_LOG_STRIP, STREAM_IDLE_TIMEOUT_SECS, UPSTREAM_TIMEOUT_SECS, with_access_log,
};

/// A stock Envoy listening on `listen_port` that forwards every request to
/// `upstream` (`host:port` on the Docker network) over HTTP/1.1, with the
/// admin interface on [`ENVOY_ADMIN_PORT`].
///
/// # Errors
///
/// `upstream` is not `host:port`.
pub fn proxy_bootstrap(listen_port: u16, upstream: &str) -> Result<String, String> {
    let (host, port) = upstream
        .rsplit_once(':')
        .and_then(|(h, p)| Some((h, p.parse::<u16>().ok()?)))
        .filter(|(h, _)| !h.is_empty())
        .ok_or_else(|| format!("upstream {upstream:?} is not host:port"))?;
    Ok(format!(
        r"admin:
  address:
    socket_address: {{ address: 0.0.0.0, port_value: {ENVOY_ADMIN_PORT} }}
static_resources:
  listeners:
  - name: ingress
    address:
      socket_address: {{ address: 0.0.0.0, port_value: {listen_port} }}
    filter_chains:
    - filters:
      - name: envoy.filters.network.http_connection_manager
        typed_config:
          '@type': type.googleapis.com/envoy.extensions.filters.network.http_connection_manager.v3.HttpConnectionManager
          stat_prefix: ingress
          route_config:
            virtual_hosts:
            - name: all
              domains: ['*']
              routes:
              - match: {{ prefix: / }}
                route: {{ cluster: upstream }}
          http_filters:
          - name: envoy.filters.http.router
            typed_config:
              '@type': type.googleapis.com/envoy.extensions.filters.http.router.v3.Router
  clusters:
  - name: upstream
    type: STRICT_DNS
    connect_timeout: 1s
    load_assignment:
      cluster_name: upstream
      endpoints:
      - lb_endpoints:
        - endpoint:
            address:
              socket_address: {{ address: {host}, port_value: {port} }}
"
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bootstrap_names_listener_upstream_and_admin() {
        let b = proxy_bootstrap(10000, "mock:8080").unwrap();
        assert!(b.contains("port_value: 10000"));
        assert!(b.contains("address: mock, port_value: 8080"));
        assert!(b.contains(&format!("port_value: {ENVOY_ADMIN_PORT}")));
    }

    #[test]
    fn the_compose_bootstrap_is_the_generated_one() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../deploy/compose/envoy.yaml"
        );
        let file = std::fs::read_to_string(path).unwrap();
        let start = file.find("admin:").unwrap();
        assert_eq!(
            file[start..],
            proxy_bootstrap(10000, "mock:8080").unwrap(),
            "deploy/compose/envoy.yaml drifted from proxy_bootstrap; regenerate it"
        );
    }

    #[test]
    fn a_malformed_upstream_is_refused() {
        for bad in ["mock", "mock:", ":80", "mock:http"] {
            assert!(proxy_bootstrap(1, bad).is_err(), "{bad}");
        }
    }
}
