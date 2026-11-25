//! The capture half of the module bootstrap (P09, ADR 0011): the mirror
//! routes, the access log and the bridge's clusters. Re-exported from
//! [`crate::envoy`] through [`crate::module_yaml`].

use std::fmt::Write as _;

use crate::module_yaml::cluster;

/// Where the capture bridge listens (P09, ADR 0011).
#[derive(Debug, Clone, Copy)]
pub struct Capture<'a> {
    /// `host:port` of its mirror receiver (HTTP/2).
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
/// `x-tpx-route` (captured routes), mirrored to the bridge: those the
/// filter marks `x-tpx-mirror: large` to the bridge's large-body cluster,
/// the rest to its main one (P12.14).
pub(crate) fn region_route(r: &str, mirror: bool) -> String {
    if mirror {
        let captured = |extra: &str, cluster: &str| {
            format!(
                "              - match: {{ prefix: /, headers: [{{ name: x-tpx-cluster, string_match: {{ exact: {r} }} }}, {{ name: x-tpx-route, present_match: true }}{extra}] }}
                route:
                  cluster: tpuf_{r}
                  timeout: 0s
                  request_mirror_policies:
                  - cluster: {cluster}
                    runtime_fraction: {{ default_value: {{ numerator: 100 }} }}
"
            )
        };
        let mut out = captured(
            ", { name: x-tpx-mirror, string_match: { exact: large } }",
            "tpx_bridge_large",
        );
        out.push_str(&captured("", "tpx_bridge"));
        out
    } else {
        format!(
            "              - match: {{ prefix: /, headers: [{{ name: x-tpx-cluster, string_match: {{ exact: {r} }} }}] }}
                route: {{ cluster: tpuf_{r}, timeout: 0s }}
"
        )
    }
}

/// Mirrors of large or unsized bodies that Envoy sends at once, across its
/// workers. Envoy applies no buffer limit to a mirror, so each one in
/// flight can hold its whole body while the bridge falls behind. With a
/// connection to the bridge up, Envoy drops a mirror past this many at
/// once rather than queue it, and the bridge counts a gap. Small mirrors
/// keep Envoy's default of 1,024, which a burst of small writes needs
/// (P12.14).
pub(crate) const LARGE_MIRRORS_IN_FLIGHT: u32 = 32;

/// Large mirrors that may wait for a connection to the bridge: only while
/// a worker connects, at Envoy's start or after the bridge restarts. Each
/// also holds its body, so Envoy holds at most 40 large bodies (P12.14).
pub(crate) const LARGE_MIRRORS_PENDING: u32 = 8;

/// The bridge's clusters, all HTTP/2: mirrors, large mirrors and the access
/// log. For the mirrors that is what keeps their order: each worker sends
/// every mirror of a cluster as a stream on one connection (the bridge
/// allows 1,024 streams on each), so the bridge sees a client's sequential
/// writes in order, where an HTTP/1.1 pool could start a later mirror on
/// an idle connection while an earlier one waits for a new one (P09-AC4).
/// A large mirror and a small one go on two connections. Each one's
/// headers leave when its write starts, before the client has the answer
/// it waits for to send the next, unless the mirror waits for a connection.
pub(crate) fn bridge_clusters(c: &Capture<'_>) -> Result<String, String> {
    let h2 = |s: String| s.replace("http_protocol_options: {}", "http2_protocol_options: {}");
    let mut out = h2(cluster("tpx_bridge", c.mirror, None, false)?);
    out.push_str(&h2(cluster("tpx_bridge_large", c.mirror, None, false)?));
    let n = (LARGE_MIRRORS_IN_FLIGHT, LARGE_MIRRORS_PENDING);
    writeln!(
        out,
        "    circuit_breakers:\n      thresholds:\n      - {{ max_requests: {}, max_pending_requests: {} }}",
        n.0, n.1
    )
    .map_err(|e| e.to_string())?;
    out.push_str(&h2(cluster("tpx_bridge_als", c.access_log, None, false)?));
    Ok(out)
}
