//! The module image's bootstrap ([`module_bootstrap`]) and the
//! `deploy/envoy/module.yaml` it generates. Re-exported from
//! [`crate::envoy`].

use std::fmt::Write as _;

pub use crate::module_capture::{BRIDGE_CLUSTER, Capture};
use crate::module_capture::{bridge_cluster, capturing_config, early_header_mutation};
use crate::services::ENVOY_ADMIN_PORT;
pub(crate) use crate::yaml_limits::{UPSTREAM_TIMEOUT_SECS, admin_on_localhost, idle_timeout};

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
    /// Capture on streams to the bridge (ADR 0031).
    pub capture: Option<Capture<'a>>,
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

/// Envoy answers `GET /healthz` itself, before the brain (P17, H9 of the
/// review): 200 while it serves, 503 once it drains or the admin API's
/// `/healthcheck/fail` is posted. One exact `:path` match per request.
pub(crate) fn health_check() -> &'static str {
    "          - name: envoy.filters.http.health_check
            typed_config:
              '@type': type.googleapis.com/envoy.extensions.filters.http.health_check.v3.HealthCheck
              pass_through_mode: false
              headers:
              - name: ':path'
                string_match: { exact: /healthz }
"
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
{idle}          route_config:
            virtual_hosts:
            - name: all
              domains: ['*']
              routes:
              - match: {{ prefix: / }}
                route: {{ cluster: plain, timeout: {UPSTREAM_TIMEOUT_SECS}s }}
          http_filters:
{router}",
        idle = idle_timeout(),
        router = router(),
    )
}

/// Admin, up to the first listener.
fn admin() -> String {
    format!(
        "admin:
  address:
    socket_address: {{ address: 0.0.0.0, port_value: {ENVOY_ADMIN_PORT} }}
static_resources:
  listeners:
"
    )
}

/// One module listener and its routes.
fn module_listener(
    name: &str,
    listen: u16,
    routes: &str,
    config: &str,
    body: &str,
    log: bool,
) -> String {
    format!(
        "  - name: {name}
    address:
      socket_address: {{ address: 0.0.0.0, port_value: {listen} }}
    filter_chains:
    - filters:
      - name: envoy.filters.network.http_connection_manager
        typed_config:
          '@type': type.googleapis.com/envoy.extensions.filters.network.http_connection_manager.v3.HttpConnectionManager
          stat_prefix: {name}
{idle}{log}          route_config:
            virtual_hosts:
            - name: tpuf
              domains: ['*']
              routes:
{routes}              - match: {{ prefix: / }}
                direct_response: {{ status: 502, body: {{ inline_string: '{body}' }} }}
          http_filters:
{health}          - name: envoy.filters.http.dynamic_modules
            typed_config:
              '@type': type.googleapis.com/envoy.extensions.filters.http.dynamic_modules.v3.DynamicModuleFilter
              dynamic_module_config: {{ name: tpx_module }}
              filter_name: tpx
              filter_config:
                '@type': type.googleapis.com/google.protobuf.StringValue
                value: '{config}'
{router}",
        idle = idle_timeout(),
        log = if log { early_header_mutation() } else { "" },
        health = health_check(),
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
        let n = r.name;
        let _ = write!(
            routes,
            "              - match: {{ prefix: /, headers: [{{ name: x-tpx-cluster, string_match: {{ exact: {n} }} }}] }}
                route: {{ cluster: tpuf_{n}, timeout: {UPSTREAM_TIMEOUT_SECS}s }}
"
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
/// cluster, and one cluster per region carrying the credential filter.
/// With [`Capture`], the filter config gains its `capture` block and the
/// bridge its cluster: the filter streams each captured request to the
/// bridge itself (ADR 0031), without the credential (ADR 0012).
///
/// # Errors
///
/// An upstream that is not `host:port`, a region name outside
/// `[A-Za-z0-9-_.]`, or no region.
pub fn module_bootstrap(b: &ModuleBootstrap<'_>) -> Result<String, String> {
    let (routes, mut clusters) = region_routes(b.regions)?;
    let capture = b.capture.as_ref();
    let quoted = |c: &str| c.replace('\'', "''");
    let config = match capture {
        Some(c) => capturing_config(b.filter_config, c)?,
        None => b.filter_config.to_owned(),
    };
    let body = NO_REGION_BODY.replace('\'', "''");
    let mut out = admin();
    out.push_str(&module_listener(
        "tpx",
        b.listen_port,
        &routes,
        &quoted(&config),
        &body,
        capture.is_some(),
    ));
    if let Some(port) = capture.and_then(|c| c.compare_port) {
        out.push_str(&module_listener(
            "tpx_nocapture",
            port,
            &routes,
            &quoted(b.filter_config),
            &body,
            false,
        ));
    }
    if let Some((port, upstream)) = b.plain {
        out.push_str(&plain_listener(port));
        clusters.push_str(&cluster("plain", upstream, None, false)?);
    }
    if let Some(c) = capture {
        clusters.push_str(&bridge_cluster(c)?);
    }
    out.push_str("  clusters:\n");
    out.push_str(&clusters);
    Ok(out)
}

/// Where the bridge sidecar listens in the deploy bootstrap, and the
/// filter's capture defaults (ADR 0031).
pub const DEPLOY_CAPTURE: Capture<'static> = Capture {
    bridge: "127.0.0.1:9090",
    filter: "{}",
    compare_port: None,
};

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
# resolver's socket at /run/tpx. The filter streams each captured write to
# the capture bridge sidecar and holds the client until the bridge has
# spooled its record (ADR 0031); the stream never carries a credential
# (ADR 0012, 0018). Add a region: one RegionCluster.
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
        capture: Some(DEPLOY_CAPTURE),
    })
    .map(|y| admin_on_localhost(&y))
}

#[cfg(test)]
#[path = "module_yaml_tests.rs"]
mod tests;
