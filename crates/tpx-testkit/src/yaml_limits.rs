//! Limits every generated Envoy config shares: the upstream and idle
//! timeouts (M6 of the review) and, in the shipped configs, an admin API on
//! localhost (M15); and the opt-in access log (M13).

use crate::services::ENVOY_ADMIN_PORT;

/// How long Envoy waits for turbopuffer's whole response once the request
/// is in (M6 of the review): past it the client gets Envoy's 504, not a
/// worker budget filled by requests that never end. Generous: a large
/// query or write may take seconds.
pub const UPSTREAM_TIMEOUT_SECS: u64 = 120;
/// How long a stream may carry nothing either way before Envoy resets it.
/// Above the longest capture hold (the filter's 15 s ack timeout).
pub const STREAM_IDLE_TIMEOUT_SECS: u64 = 60;

/// The connection manager's idle timeout line, after `stat_prefix`.
pub(crate) fn idle_timeout() -> String {
    format!("          stream_idle_timeout: {STREAM_IDLE_TIMEOUT_SECS}s\n")
}

/// The shipped configs bind the admin API to localhost (M15 of the
/// review): it can reset counters, change log levels and stop Envoy. The
/// testkit's own stacks keep it on every address, for the host to read.
pub(crate) fn admin_on_localhost(yaml: &str) -> String {
    yaml.replacen(
        &format!("address: 0.0.0.0, port_value: {ENVOY_ADMIN_PORT}"),
        &format!("address: 127.0.0.1, port_value: {ENVOY_ADMIN_PORT}"),
        1,
    )
}

/// The access log the guide offers, off by default (Huy chose opt-in on
/// 2026-11-26: formatting a line costs every request). One JSON line per
/// request to stdout: the decision fields the brain sets (`x-tpx-*` on the
/// upstream request), the status, and Envoy's response code details, which
/// tell the brain's own reply (`tpx_local_reply`) from a route Envoy
/// answered (`direct_response`, a region with no cluster). Never a request
/// header the client sent: those carry its credential.
pub const ACCESS_LOG: &str = "          access_log:
          - name: envoy.access_loggers.stdout
            typed_config:
              '@type': type.googleapis.com/envoy.extensions.access_loggers.stream.v3.StdoutAccessLog
              log_format:
                json_format:
                  start: '%START_TIME%'
                  method: '%REQ(:METHOD)%'
                  region: '%REQ(X-TPX-CLUSTER)%'
                  tenant: '%REQ(X-TPX-TENANT)%'
                  namespace: '%REQ(X-TPX-LOGICAL-NS)%'
                  status: '%RESPONSE_CODE%'
                  details: '%RESPONSE_CODE_DETAILS%'
                  duration_ms: '%DURATION%'
                  upstream: '%UPSTREAM_CLUSTER%'
";

/// `yaml` with [`ACCESS_LOG`] on every connection manager.
#[must_use]
pub fn with_access_log(yaml: &str) -> String {
    let idle = idle_timeout();
    yaml.replace(&idle, &format!("{idle}{ACCESS_LOG}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_admin_api_moves_to_localhost_and_nothing_else_does() {
        let y = format!(
            "a: {{ address: 0.0.0.0, port_value: {ENVOY_ADMIN_PORT} }}\nb: {{ address: 0.0.0.0, port_value: 10000 }}\n"
        );
        let out = admin_on_localhost(&y);
        assert!(out.contains(&format!("127.0.0.1, port_value: {ENVOY_ADMIN_PORT}")));
        assert!(out.contains("0.0.0.0, port_value: 10000"));
    }

    #[test]
    fn the_access_log_goes_on_every_connection_manager_and_no_client_header() {
        let y = crate::envoy::deploy_bootstrap().unwrap();
        assert!(!y.contains("access_log"), "off by default");
        let logged = with_access_log(&y);
        assert_eq!(
            logged.matches("access_log:").count(),
            y.matches("stream_idle_timeout").count()
        );
        for header in ["AUTHORIZATION", "%REQ(X-TENANT", "%REQ(X-API"] {
            assert!(!ACCESS_LOG.to_uppercase().contains(header), "{header}");
        }
    }

    /// The operations guide shows the same access log, so what an operator
    /// copies is what the e2e tier runs.
    #[test]
    fn the_guide_shows_the_access_log_the_tests_run() {
        let guide = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../docs/guide/operations.md"
        ))
        .unwrap();
        let mut block = String::new();
        for l in ACCESS_LOG.lines() {
            block.push_str(l.strip_prefix("          ").unwrap_or(l));
            block.push('\n');
        }
        assert!(guide.contains(&format!("```yaml\n{block}```")), "{block}");
    }

    /// P18-AC2: every shipped config bounds turbopuffer's answer and a
    /// silent stream, and keeps its admin API on localhost.
    #[test]
    fn p18_ac2_the_shipped_configs_have_finite_timeouts_and_a_local_admin() {
        for y in [
            crate::envoy::deploy_bootstrap(),
            crate::envoy::deploy_extproc_bootstrap(),
            crate::envoy::deploy_one_region_bootstrap(),
        ] {
            let y = y.unwrap();
            assert!(!y.contains("timeout: 0s"), "{y}");
            assert!(y.contains(&format!("timeout: {UPSTREAM_TIMEOUT_SECS}s")));
            assert!(y.contains(&format!("stream_idle_timeout: {STREAM_IDLE_TIMEOUT_SECS}s")));
            assert!(y.contains(&format!("127.0.0.1, port_value: {ENVOY_ADMIN_PORT}")));
            assert!(!y.contains(&format!("0.0.0.0, port_value: {ENVOY_ADMIN_PORT}")));
        }
    }
}
