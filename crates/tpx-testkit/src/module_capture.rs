//! The capture half of the module bootstrap (ADR 0031): the filter's
//! `capture` block, the bridge's cluster, and the early header mutation the
//! bridge's dedupe relies on. Re-exported from [`crate::envoy`] through
//! [`crate::module_yaml`].

use serde_json::Value;

use crate::module_yaml::cluster;

/// The bridge's cluster, named by the filter's `capture.cluster`.
pub const BRIDGE_CLUSTER: &str = "tpx_bridge";

/// Where the capture bridge listens, and how the filter waits for it
/// (ADR 0031).
#[derive(Debug, Clone, Copy)]
pub struct Capture<'a> {
    /// `host:port` of its capture receiver (HTTP/2).
    pub bridge: &'a str,
    /// The filter's `capture` block as JSON, `{}` for its defaults. Its
    /// `cluster` is always [`BRIDGE_CLUSTER`].
    pub filter: &'a str,
    /// A second module listener on this port with no capture, for
    /// measuring what capture costs (P09-AC7).
    pub compare_port: Option<u16>,
}

/// The early header mutation that drops a client's `x-request-id` before
/// Envoy assigns one: the bridge dedupes records by that id, so a client
/// choosing it could have two writes, or two tenants' writes, taken for one.
pub(crate) fn early_header_mutation() -> &'static str {
    "          early_header_mutation_extensions:
          - name: envoy.http.early_header_mutation.header_mutation
            typed_config:
              '@type': type.googleapis.com/envoy.extensions.http.early_header_mutation.header_mutation.v3.HeaderMutation
              mutations:
              - remove: x-request-id
"
}

/// `config` with the `capture` block of `c` added.
pub(crate) fn capturing_config(config: &str, c: &Capture<'_>) -> Result<String, String> {
    let mut config: Value =
        serde_json::from_str(config).map_err(|e| format!("filter config: {e}"))?;
    let mut block: Value =
        serde_json::from_str(c.filter).map_err(|e| format!("capture block: {e}"))?;
    let (Some(obj), Some(b)) = (config.as_object_mut(), block.as_object_mut()) else {
        return Err("the filter config and its capture block must be JSON objects".into());
    };
    b.insert("cluster".into(), BRIDGE_CLUSTER.into());
    obj.insert("capture".into(), block);
    Ok(config.to_string())
}

/// The bridge's cluster: HTTP/2, so one worker's capture streams share a
/// connection (the bridge allows 1,024 streams on each), with circuit
/// breakers well above what the filter's budget admits, so that Envoy never
/// refuses a capture stream the filter would let through.
pub(crate) fn bridge_cluster(c: &Capture<'_>) -> Result<String, String> {
    let mut out = cluster(BRIDGE_CLUSTER, c.bridge, None, false)?
        .replace("http_protocol_options: {}", "http2_protocol_options: {}");
    out.push_str(
        "    circuit_breakers:
      thresholds:
      - max_connections: 1024
        max_pending_requests: 65536
        max_requests: 65536
",
    );
    Ok(out)
}
