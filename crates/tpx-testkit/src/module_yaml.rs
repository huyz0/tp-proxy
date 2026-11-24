//! The module image's bootstrap ([`module_bootstrap`]) and the
//! `deploy/envoy/module.yaml` it generates. Re-exported from
//! [`crate::envoy`].

use std::fmt::Write as _;

use crate::services::ENVOY_ADMIN_PORT;

/// One region's turbopuffer cluster, `tpuf_<name>`, chosen when the grant's
/// region is `name` (ADR 0017).
#[derive(Debug, Clone, Copy)]
pub struct RegionCluster<'a> {
    /// The region, as the resolver names it.
    pub name: &'a str,
    /// `host:port`.
    pub upstream: &'a str,
    /// TLS with this SNI and HTTP/2, as real turbopuffer; `None` is
    /// plaintext HTTP/1.1, which the mocks speak.
    pub tls_sni: Option<&'a str>,
}

/// A bootstrap for the module image.
#[derive(Debug, Clone, Copy)]
pub struct ModuleBootstrap<'a> {
    /// The module listener.
    pub listen_port: u16,
    /// A router-only listener on this port to `host:port`, with no module
    /// and no credential filter: the "Envoy only" leg of the three-leg
    /// method.
    pub plain: Option<(u16, &'a str)>,
    /// The region clusters, in route order.
    pub regions: &'a [RegionCluster<'a>],
    /// The filter config JSON (`tpx_filter::FilterConfig`), one line.
    pub filter_config: &'a str,
}

/// The reply for a grant whose region has no cluster.
pub const NO_REGION_BODY: &str =
    r#"{"status":"error","error":"invalid_grant: the tenant resolver returned an unusable grant"}"#;

fn host_port(upstream: &str) -> Result<(&str, u16), String> {
    upstream
        .rsplit_once(':')
        .and_then(|(h, p)| Some((h, p.parse::<u16>().ok()?)))
        .filter(|(h, _)| !h.is_empty())
        .ok_or_else(|| format!("upstream {upstream:?} is not host:port"))
}

fn region_valid(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
}

pub(crate) fn router() -> &'static str {
    "          - name: envoy.filters.http.router
            typed_config:
              '@type': type.googleapis.com/envoy.extensions.filters.http.router.v3.Router
"
}

pub(crate) fn cluster(
    name: &str,
    upstream: &str,
    tls_sni: Option<&str>,
    credential: bool,
) -> Result<String, String> {
    let (host, port) = host_port(upstream)?;
    let protocol = if tls_sni.is_some() {
        "http2_protocol_options: {}"
    } else {
        "http_protocol_options: {}"
    };
    let mut c = format!(
        "  - name: {name}
    type: STRICT_DNS
    connect_timeout: 1s
    load_assignment:
      cluster_name: {name}
      endpoints:
      - lb_endpoints:
        - endpoint:
            address:
              socket_address: {{ address: {host}, port_value: {port} }}
    typed_extension_protocol_options:
      envoy.extensions.upstreams.http.v3.HttpProtocolOptions:
        '@type': type.googleapis.com/envoy.extensions.upstreams.http.v3.HttpProtocolOptions
        explicit_http_config: {{ {protocol} }}
"
    );
    if credential {
        // ADR 0018: the module leaves the key in filter state; only this
        // upstream filter, on the turbopuffer clusters alone, turns it into
        // a header, after the mirror has copied the request.
        c.push_str(
            "        http_filters:
        - name: envoy.filters.http.header_mutation
          typed_config:
            '@type': type.googleapis.com/envoy.extensions.filters.http.header_mutation.v3.HeaderMutation
            mutations:
              request_mutations:
              - append:
                  header: { key: authorization, value: 'Bearer %FILTER_STATE(tpx.credential:PLAIN)%' }
                  append_action: OVERWRITE_IF_EXISTS_OR_ADD
        - name: envoy.filters.http.upstream_codec
          typed_config:
            '@type': type.googleapis.com/envoy.extensions.filters.http.upstream_codec.v3.UpstreamCodec
",
        );
    }
    if let Some(sni) = tls_sni {
        let _ = write!(
            c,
            "    transport_socket:
      name: envoy.transport_sockets.tls
      typed_config:
        '@type': type.googleapis.com/envoy.extensions.transport_sockets.tls.v3.UpstreamTlsContext
        sni: {sni}
        common_tls_context:
          validation_context:
            trusted_ca: {{ filename: {TRUSTED_CA} }}
            match_typed_subject_alt_names:
            - san_type: DNS
              matcher: {{ exact: {sni} }}
"
        );
    }
    Ok(c)
}

/// The CA bundle every TLS cluster verifies turbopuffer against: each
/// tenant's key goes out in `authorization`, so an unverified peer would
/// collect them all. The module image's system bundle.
pub(crate) const TRUSTED_CA: &str = "/etc/ssl/certs/ca-certificates.crt";

/// The router-only listener of the three-leg method.
pub(crate) fn plain_listener(port: u16) -> String {
    format!(
            "  - name: plain
    address:
      socket_address: {{ address: 0.0.0.0, port_value: {port} }}
    filter_chains:
    - filters:
      - name: envoy.filters.network.http_connection_manager
        typed_config:
          '@type': type.googleapis.com/envoy.extensions.filters.network.http_connection_manager.v3.HttpConnectionManager
          stat_prefix: plain
          route_config:
            virtual_hosts:
            - name: all
              domains: ['*']
              routes:
              - match: {{ prefix: / }}
                route: {{ cluster: plain, timeout: 0s }}
          http_filters:
{router}",
        router = router(),
    )
}

/// Admin and the module listener, up to its clusters.
fn module_listener(listen: u16, routes: &str, config: &str, body: &str) -> String {
    format!(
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
          - name: envoy.filters.http.dynamic_modules
            typed_config:
              '@type': type.googleapis.com/envoy.extensions.filters.http.dynamic_modules.v3.DynamicModuleFilter
              dynamic_module_config: {{ name: tpx_module }}
              filter_name: tpx
              filter_config:
                '@type': type.googleapis.com/google.protobuf.StringValue
                value: '{config}'
{router}",
        router = router(),
    )
}

/// One header-matched route and one credential-carrying cluster per
/// region, as `(routes, clusters)`. Both backends route the same way: the
/// brain sets `x-tpx-cluster` and clears the route cache, so the re-match
/// lands on a region's cluster or on the catch-all 502 after these routes,
/// never on a 404 (ADR 0017).
pub(crate) fn region_routes(regions: &[RegionCluster<'_>]) -> Result<(String, String), String> {
    if regions.is_empty() {
        return Err("a module bootstrap needs at least one region".into());
    }
    let mut routes = String::new();
    let mut clusters = String::new();
    for r in regions {
        if !region_valid(r.name) {
            return Err(format!("region {:?} is not a valid cluster suffix", r.name));
        }
        let _ = write!(
            routes,
            "              - match: {{ prefix: /, headers: [{{ name: x-tpx-cluster, string_match: {{ exact: {0} }} }}] }}
                route: {{ cluster: tpuf_{0}, timeout: 0s }}
",
            r.name
        );
        clusters.push_str(&cluster(
            &format!("tpuf_{}", r.name),
            r.upstream,
            r.tls_sni,
            true,
        )?);
    }
    Ok((routes, clusters))
}

/// The module bootstrap: one listener with the `tpx` filter and a
/// header-matched route per region, a catch-all 502 for a region with no
/// cluster, and one cluster per region carrying the credential filter. No
/// access log lists a credential header (ADR 0018); P09 adds the access log.
///
/// # Errors
///
/// An upstream that is not `host:port`, a region name outside
/// `[A-Za-z0-9-_.]`, or no region.
pub fn module_bootstrap(b: &ModuleBootstrap<'_>) -> Result<String, String> {
    let (routes, mut clusters) = region_routes(b.regions)?;
    let config = b.filter_config.replace('\'', "''");
    let body = NO_REGION_BODY.replace('\'', "''");
    let mut out = module_listener(b.listen_port, &routes, &config, &body);
    if let Some((port, upstream)) = b.plain {
        out.push_str(&plain_listener(port));
        clusters.push_str(&cluster("plain", upstream, None, false)?);
    }
    out.push_str("  clusters:\n");
    out.push_str(&clusters);
    Ok(out)
}

/// The filter config and regions `deploy/envoy/module.yaml` is generated
/// from: two turbopuffer regions over TLS, one mounted key.
pub const DEPLOY_FILTER_CONFIG: &str = r#"{"resolver_socket":"/run/tpx/resolver.sock","resolver_deadline_ms":50,"credential_files":{"tpuf-prod":"/etc/tpx/keys/tpuf-prod"}}"#;

/// See [`DEPLOY_FILTER_CONFIG`].
pub const DEPLOY_REGIONS: &[RegionCluster<'static>] = &[
    RegionCluster {
        name: "gcp-us-central1",
        upstream: "gcp-us-central1.turbopuffer.com:443",
        tls_sni: Some("gcp-us-central1.turbopuffer.com"),
    },
    RegionCluster {
        name: "aws-us-east-1",
        upstream: "aws-us-east-1.turbopuffer.com:443",
        tls_sni: Some("aws-us-east-1.turbopuffer.com"),
    },
];

/// The comment `deploy/envoy/module.yaml` starts with.
pub const DEPLOY_HEADER: &str = "\
# Generated: tpx-testkit `envoy::deploy_bootstrap()`. A testkit test fails if
# this file drifts; regenerate with
#   TPX_REGENERATE=1 cargo test -p tpx-testkit deploy_module_yaml
#
# The module image (`cargo xtask images module`) in front of two turbopuffer
# regions. The tpx filter rewrites the path, sets x-tpx-cluster to the
# grant's region and clears the route cache, so the header-matched routes
# pick the region's cluster (ADR 0017). The tenant's key rides in the
# tpx.credential filter state and only each turbopuffer cluster's upstream
# header_mutation filter turns it into authorization (ADR 0018). Mount the
# key named by each secret_ref at the path credential_files gives, and the
# resolver's socket at /run/tpx. Add a region: one RegionCluster.
";

/// `deploy/envoy/module.yaml`'s bootstrap.
///
/// # Errors
///
/// Never for the constants; see [`module_bootstrap`].
pub fn deploy_bootstrap() -> Result<String, String> {
    module_bootstrap(&ModuleBootstrap {
        listen_port: 10000,
        plain: None,
        regions: DEPLOY_REGIONS,
        filter_config: DEPLOY_FILTER_CONFIG,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn local(upstream: &str) -> [RegionCluster<'_>; 1] {
        [RegionCluster {
            name: "local",
            upstream,
            tls_sni: None,
        }]
    }

    #[test]
    fn the_module_bootstrap_routes_each_region_and_injects_only_upstream() {
        let regions = [
            RegionCluster {
                name: "local",
                upstream: "mock:8080",
                tls_sni: None,
            },
            RegionCluster {
                name: "b",
                upstream: "mf:8787",
                tls_sni: None,
            },
        ];
        let y = module_bootstrap(&ModuleBootstrap {
            listen_port: 10000,
            plain: Some((10001, "mock:8080")),
            regions: &regions,
            filter_config: r#"{"decision_header":true,"x":"it's"}"#,
        })
        .unwrap();
        assert!(
            y.contains("exact: b } }] }\n                route: { cluster: tpuf_b"),
            "{y}"
        );
        assert!(y.contains("socket_address: { address: mf, port_value: 8787 }"));
        assert!(
            y.contains(r#"value: '{"decision_header":true,"x":"it''s"}'"#),
            "{y}"
        );
        assert_eq!(y.matches("FILTER_STATE(tpx.credential:PLAIN)").count(), 2);
        assert!(y.contains("- name: plain\n    type: STRICT_DNS"));
        assert!(y.contains("port_value: 10001"));
        assert!(!y.contains("access_log"), "P09 adds the access log");
        assert!(y.contains("http_protocol_options: {}") && !y.contains("UpstreamTlsContext"));
    }

    #[test]
    fn bad_module_bootstraps_are_refused() {
        let b = |regions: &[RegionCluster<'_>]| {
            module_bootstrap(&ModuleBootstrap {
                listen_port: 1,
                plain: None,
                regions,
                filter_config: "{}",
            })
        };
        assert!(b(&[]).unwrap_err().contains("at least one region"));
        assert!(b(&local("nope")).unwrap_err().contains("host:port"));
        let bad = [RegionCluster {
            name: "a b",
            upstream: "m:1",
            tls_sni: None,
        }];
        assert!(b(&bad).unwrap_err().contains("not a valid"));
    }

    #[test]
    fn deploy_module_yaml_is_the_generated_one() {
        let y = deploy_bootstrap().unwrap();
        assert_eq!(y.matches("UpstreamTlsContext").count(), 2);
        assert_eq!(y.matches("http2_protocol_options").count(), 2);
        // Every TLS cluster verifies the peer: the tenants' keys go to it.
        assert_eq!(y.matches(TRUSTED_CA).count(), 2);
        assert_eq!(y.matches("san_type: DNS").count(), 2);
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../deploy/envoy/module.yaml"
        );
        if std::env::var_os("TPX_REGENERATE").is_some() {
            std::fs::write(path, format!("{DEPLOY_HEADER}{y}")).unwrap();
        }
        let file = std::fs::read_to_string(path).unwrap();
        assert!(file.starts_with(DEPLOY_HEADER), "keep the header");
        let start = file.find("admin:").unwrap();
        assert_eq!(
            file[start..],
            y,
            "deploy/envoy/module.yaml drifted from deploy_bootstrap; regenerate it"
        );
    }
}
