//! The capture half of the module bootstrap (P09, ADR 0011): the mirror
//! routes, the access log and the bridge's clusters. Re-exported from
//! [`crate::envoy`] through [`crate::module_yaml`].

use std::fmt::Write as _;

use crate::module_yaml::cluster;

/// Where the capture bridge listens (P09, ADR 0011).
#[derive(Debug, Clone, Copy)]
pub struct Capture<'a> {
    /// `host:port` of its mirror receiver (HTTP/1.1).
    pub mirror: &'a str,
    /// `host:port` of its access-log receiver (gRPC).
    pub access_log: &'a str,
    /// A second module listener on this port with no capture, for
    /// measuring what capture costs (P09-AC7).
    pub compare_port: Option<u16>,
}

/// The request headers the access log keeps: the module's identity
/// headers and never a credential (ADR 0018, 0019).
pub const LOGGED_HEADERS: &[&str] = &[
    "x-tpx-tenant",
    "x-tpx-logical-ns",
    "x-tpx-physical-ns",
    "x-tpx-cluster",
    "x-tpx-route",
];

/// The capture listener's gRPC access log to the bridge, kept for captured
/// routes only, and the early header mutation that drops a client's
/// `x-request-id` before Envoy assigns one: the bridge joins a mirror and
/// its outcome by that id, so a client choosing it could pair two writes,
/// or two tenants' writes, and have both dead-lettered.
pub(crate) fn access_log() -> String {
    let mut headers = String::new();
    for h in LOGGED_HEADERS {
        let _ = write!(headers, "\n                - {h}");
    }
    format!(
        "          early_header_mutation_extensions:
          - name: envoy.http.early_header_mutation.header_mutation
            typed_config:
              '@type': type.googleapis.com/envoy.extensions.http.early_header_mutation.header_mutation.v3.HeaderMutation
              mutations:
              - remove: x-request-id
          access_log:
          - name: envoy.access_loggers.http_grpc
            filter:
              header_filter: {{ header: {{ name: x-tpx-route, present_match: true }} }}
            typed_config:
              '@type': type.googleapis.com/envoy.extensions.access_loggers.grpc.v3.HttpGrpcAccessLogConfig
              common_config:
                log_name: tpx
                transport_api_version: V3
                grpc_service: {{ envoy_grpc: {{ cluster_name: tpx_bridge_als }} }}
                buffer_flush_interval: 0.05s
              additional_request_headers_to_log:{headers}
"
    )
}

/// The route for region `r`; with `mirror`, only for requests carrying
/// `x-tpx-route` (captured routes), mirrored to the bridge.
pub(crate) fn region_route(r: &str, mirror: bool) -> String {
    if mirror {
        format!(
            "              - match: {{ prefix: /, headers: [{{ name: x-tpx-cluster, string_match: {{ exact: {r} }} }}, {{ name: x-tpx-route, present_match: true }}] }}
                route:
                  cluster: tpuf_{r}
                  timeout: 0s
                  request_mirror_policies:
                  - cluster: tpx_bridge
                    runtime_fraction: {{ default_value: {{ numerator: 100 }} }}
"
        )
    } else {
        format!(
            "              - match: {{ prefix: /, headers: [{{ name: x-tpx-cluster, string_match: {{ exact: {r} }} }}] }}
                route: {{ cluster: tpuf_{r}, timeout: 0s }}
"
        )
    }
}

/// The bridge's two clusters, both HTTP/2. For the mirrors that is what
/// keeps their order: each worker sends every mirror as a stream on one
/// connection, so the bridge sees a client's sequential writes in order,
/// where an HTTP/1.1 pool could start a later mirror on an idle connection
/// while an earlier one waits for a new one (P09-AC4).
pub(crate) fn bridge_clusters(c: &Capture<'_>) -> Result<String, String> {
    let h2 = |s: String| s.replace("http_protocol_options: {}", "http2_protocol_options: {}");
    let mut out = h2(cluster("tpx_bridge", c.mirror, None, false)?);
    out.push_str(&h2(cluster("tpx_bridge_als", c.access_log, None, false)?));
    Ok(out)
}
