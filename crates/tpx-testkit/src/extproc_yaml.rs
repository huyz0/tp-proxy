//! The ext_proc stack's bootstrap ([`extproc_bootstrap`]) and the
//! `deploy/envoy/extproc.yaml` it generates. Re-exported from
//! [`crate::envoy`].
//!
//! Stock Envoy runs `envoy.filters.http.ext_proc` against `tpx-extproc` on
//! a Unix socket, then `set_filter_state` and `header_mutation`, which turn
//! the service's `x-tpx-credential` header into the same `tpx.credential`
//! filter state the module sets and remove the header before the router
//! (ADR 0026). Routes and clusters are the module's (ADR 0017, 0018).

use std::fmt::Write as _;

use crate::module_yaml::{
    DEPLOY_REGIONS, NO_REGION_BODY, RegionCluster, plain_listener, region_routes, router,
};
use crate::services::ENVOY_ADMIN_PORT;

/// The header the service hands the credential over in; it never passes
/// the router.
pub const EXTPROC_CREDENTIAL_HEADER: &str = "x-tpx-credential";

/// Every mode `tpx_extproc::allowed_modes` returns, in Envoy's YAML, for
/// `allowed_override_modes`. A `tpx-extproc` test holds the two equal.
pub const ALLOWED_MODES: [&str; 4] = [
    "{ request_header_mode: SEND, response_header_mode: SEND, request_body_mode: NONE, response_body_mode: NONE, request_trailer_mode: SKIP, response_trailer_mode: SKIP }",
    "{ request_header_mode: SEND, response_header_mode: SKIP, request_body_mode: STREAMED, response_body_mode: NONE, request_trailer_mode: SEND, response_trailer_mode: SKIP }",
    "{ request_header_mode: SEND, response_header_mode: SEND, request_body_mode: STREAMED, response_body_mode: NONE, request_trailer_mode: SEND, response_trailer_mode: SKIP }",
    "{ request_header_mode: SEND, response_header_mode: SEND, request_body_mode: NONE, response_body_mode: BUFFERED, request_trailer_mode: SKIP, response_trailer_mode: SKIP }",
];

/// The configured mode: request headers only. Everything else is asked
/// for per request.
pub const BASE_MODE: &str = "{ request_header_mode: SEND, response_header_mode: SKIP, request_body_mode: NONE, response_body_mode: NONE, request_trailer_mode: SKIP, response_trailer_mode: SKIP }";

/// A bootstrap for stock Envoy in front of `tpx-extproc`.
#[derive(Debug, Clone, Copy)]
pub struct ExtProcBootstrap<'a> {
    /// The proxy listener.
    pub listen_port: u16,
    /// A router-only listener on this port to `host:port`, as in the
    /// module bootstrap.
    pub plain: Option<(u16, &'a str)>,
    /// The region clusters, in route order.
    pub regions: &'a [RegionCluster<'a>],
    /// The service's Unix socket.
    pub socket: &'a str,
    /// How long Envoy waits for each answer. A miss waits on the resolver,
    /// so this is above the resolver deadline.
    pub message_timeout_ms: u64,
}

fn extproc_filters(message_timeout_ms: u64) -> String {
    let mut modes = String::new();
    for m in ALLOWED_MODES {
        let _ = writeln!(modes, "              - {m}");
    }
    format!(
        "          - name: envoy.filters.http.ext_proc
            typed_config:
              '@type': type.googleapis.com/envoy.extensions.filters.http.ext_proc.v3.ExternalProcessor
              grpc_service: {{ envoy_grpc: {{ cluster_name: tpx_extproc }} }}
              failure_mode_allow: false
              message_timeout: {secs}.{millis:03}s
              processing_mode: {BASE_MODE}
              allow_mode_override: true
              allowed_override_modes:
{modes}          - name: envoy.filters.http.set_filter_state
            typed_config:
              '@type': type.googleapis.com/envoy.extensions.filters.http.set_filter_state.v3.Config
              on_request_headers:
              - object_key: tpx.credential
                factory_key: envoy.string
                format_string: {{ text_format_source: {{ inline_string: '%REQ({EXTPROC_CREDENTIAL_HEADER})%' }} }}
          - name: envoy.filters.http.header_mutation
            typed_config:
              '@type': type.googleapis.com/envoy.extensions.filters.http.header_mutation.v3.HeaderMutation
              mutations:
                request_mutations:
                - remove: {EXTPROC_CREDENTIAL_HEADER}
",
        secs = message_timeout_ms / 1000,
        millis = message_timeout_ms % 1000,
    )
}

fn extproc_cluster(socket: &str) -> String {
    format!(
        "  - name: tpx_extproc
    type: STATIC
    connect_timeout: 1s
    load_assignment:
      cluster_name: tpx_extproc
      endpoints:
      - lb_endpoints:
        - endpoint:
            address:
              pipe: {{ path: {socket} }}
    typed_extension_protocol_options:
      envoy.extensions.upstreams.http.v3.HttpProtocolOptions:
        '@type': type.googleapis.com/envoy.extensions.upstreams.http.v3.HttpProtocolOptions
        explicit_http_config: {{ http2_protocol_options: {{}} }}
"
    )
}

/// The ext_proc bootstrap: the module bootstrap's routes and clusters, with
/// the ext_proc filter and the credential filters in place of the module,
/// and the service's cluster on its Unix socket. A crashed or absent
/// service is 500 (`failure_mode_allow: false`).
///
/// # Errors
///
/// As [`crate::envoy::module_bootstrap`], or a socket path that is not
/// absolute.
pub fn extproc_bootstrap(b: &ExtProcBootstrap<'_>) -> Result<String, String> {
    if !b.socket.starts_with('/') || b.socket.contains(char::is_whitespace) {
        return Err(format!("socket {:?} is not an absolute path", b.socket));
    }
    let (routes, mut clusters) = region_routes(b.regions)?;
    let body = NO_REGION_BODY.replace('\'', "''");
    let mut out = format!(
        "admin:
  address:
    socket_address: {{ address: 0.0.0.0, port_value: {ENVOY_ADMIN_PORT} }}
static_resources:
  listeners:
  - name: tpx
    address:
      socket_address: {{ address: 0.0.0.0, port_value: {listen} }}
    filter_chains:
    - filters:
      - name: envoy.filters.network.http_connection_manager
        typed_config:
          '@type': type.googleapis.com/envoy.extensions.filters.network.http_connection_manager.v3.HttpConnectionManager
          stat_prefix: tpx
          route_config:
            virtual_hosts:
            - name: tpuf
              domains: ['*']
              routes:
{routes}              - match: {{ prefix: / }}
                direct_response: {{ status: 502, body: {{ inline_string: '{body}' }} }}
          http_filters:
{health}{filters}{router}",
        listen = b.listen_port,
        health = crate::module_yaml::health_check(),
        filters = extproc_filters(b.message_timeout_ms),
        router = router(),
    );
    if let Some((port, upstream)) = b.plain {
        out.push_str(&plain_listener(port));
        clusters.push_str(&crate::module_yaml::cluster(
            "plain", upstream, None, false,
        )?);
    }
    clusters.push_str(&extproc_cluster(b.socket));
    out.push_str("  clusters:\n");
    out.push_str(&clusters);
    Ok(out)
}

/// The comment `deploy/envoy/extproc.yaml` starts with.
pub const DEPLOY_EXTPROC_HEADER: &str = "\
# Generated: tpx-testkit `envoy::deploy_extproc_bootstrap()`. A testkit test
# fails if this file drifts; regenerate with
#   TPX_REGENERATE=1 cargo test -p tpx-testkit deploy_extproc_yaml
#
# Stock Envoy v1.37 in front of the same two turbopuffer regions as
# module.yaml, with the brain out of process: `tpx-extproc --config
# <filter config JSON> --socket /run/tpx/extproc.sock` beside it, sharing
# /run/tpx (the resolver's socket is there too). The service answers each
# request's headers with the path rewrite, x-tpx-cluster and a route cache
# clear, so the header-matched routes pick the region's cluster (ADR 0017),
# and asks per request for the body and response phases the route needs.
# The tenant's key comes back as x-tpx-credential; set_filter_state turns it
# into the tpx.credential filter state and header_mutation removes it before
# the router, so only each turbopuffer cluster's upstream filter turns it
# into authorization (ADR 0018, 0026). A service that is down is 500.
";

/// The message timeout in the deploy bootstrap: well above the deploy
/// filter config's 50 ms resolver deadline.
pub const DEPLOY_MESSAGE_TIMEOUT_MS: u64 = 1_000;

/// `deploy/envoy/extproc.yaml`'s bootstrap.
///
/// # Errors
///
/// Never for the constants; see [`extproc_bootstrap`].
pub fn deploy_extproc_bootstrap() -> Result<String, String> {
    extproc_bootstrap(&ExtProcBootstrap {
        listen_port: 10000,
        plain: None,
        regions: DEPLOY_REGIONS,
        socket: "/run/tpx/extproc.sock",
        message_timeout_ms: DEPLOY_MESSAGE_TIMEOUT_MS,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn regions() -> [RegionCluster<'static>; 2] {
        [
            RegionCluster {
                name: "local",
                upstream: "mf:8787",
                tls_sni: None,
            },
            RegionCluster {
                name: "b",
                upstream: "mock:8080",
                tls_sni: None,
            },
        ]
    }

    fn sample(plain: Option<(u16, &str)>) -> Result<String, String> {
        extproc_bootstrap(&ExtProcBootstrap {
            listen_port: 10000,
            plain,
            regions: &regions(),
            socket: "/run/tpx/extproc.sock",
            message_timeout_ms: 2_500,
        })
    }

    #[test]
    fn the_extproc_bootstrap_routes_like_the_module_and_moves_the_key_into_filter_state() {
        let y = sample(Some((10001, "mock:8080"))).unwrap();
        assert!(
            y.contains("exact: b } }] }\n                route: { cluster: tpuf_b"),
            "{y}"
        );
        assert!(y.contains("direct_response: { status: 502"));
        assert!(y.contains("failure_mode_allow: false"));
        assert!(y.contains("message_timeout: 2.500s"));
        assert!(y.contains("pipe: { path: /run/tpx/extproc.sock }"));
        assert!(y.contains(&format!("processing_mode: {BASE_MODE}")));
        for m in ALLOWED_MODES {
            assert!(y.contains(&format!("              - {m}\n")), "{m}");
        }
        // The credential: into filter state, out of the headers, before the
        // router; and only the turbopuffer clusters turn it into a header.
        let ext = y.find("envoy.filters.http.ext_proc").unwrap();
        let state = y.find("envoy.filters.http.set_filter_state").unwrap();
        let strip = y.find("- remove: x-tpx-credential").unwrap();
        let router = y.find("envoy.filters.http.router").unwrap();
        assert!(ext < state && state < strip && strip < router);
        assert!(y.contains("%REQ(x-tpx-credential)%"));
        assert_eq!(y.matches("FILTER_STATE(tpx.credential:PLAIN)").count(), 2);
        assert!(!y.contains("dynamic_modules"));
        assert!(y.contains("- name: plain\n    type: STRICT_DNS"));
        assert!(!y.contains("access_log"), "P09 adds the access log");
    }

    #[test]
    fn bad_extproc_bootstraps_are_refused() {
        let b = |socket: &'static str, regions: &'static [RegionCluster<'static>]| {
            extproc_bootstrap(&ExtProcBootstrap {
                listen_port: 1,
                plain: None,
                regions,
                socket,
                message_timeout_ms: 1,
            })
        };
        assert!(
            b("rel.sock", DEPLOY_REGIONS)
                .unwrap_err()
                .contains("absolute")
        );
        assert!(b("/a b", DEPLOY_REGIONS).unwrap_err().contains("absolute"));
        assert!(b("/s", &[]).unwrap_err().contains("at least one region"));
        assert!(sample(Some((1, "nope"))).unwrap_err().contains("host:port"));
    }

    #[test]
    fn deploy_extproc_yaml_is_the_generated_one() {
        let y = deploy_extproc_bootstrap().unwrap();
        assert_eq!(y.matches("UpstreamTlsContext").count(), 2);
        assert!(y.contains("message_timeout: 1.000s"));
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../deploy/envoy/extproc.yaml"
        );
        if std::env::var_os("TPX_REGENERATE").is_some() {
            std::fs::write(path, format!("{DEPLOY_EXTPROC_HEADER}{y}")).unwrap();
        }
        let file = std::fs::read_to_string(path).unwrap();
        assert!(file.starts_with(DEPLOY_EXTPROC_HEADER), "keep the header");
        let start = file.find("admin:").unwrap();
        assert_eq!(
            file[start..],
            y,
            "deploy/envoy/extproc.yaml drifted from deploy_extproc_bootstrap; regenerate it"
        );
    }
}
