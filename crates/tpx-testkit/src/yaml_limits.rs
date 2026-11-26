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

/// The mutation that goes with [`ACCESS_LOG`]: it drops every `x-tpx-*`
/// header the client sent before any filter runs. The brain removes them
/// before it forwards, but a reply it makes itself (a refusal, a 503) comes
/// first, and on the ext_proc backend Envoy applies no header mutation with
/// an immediate response; without this, a client could make its refused
/// request's line name any tenant.
pub const ACCESS_LOG_STRIP: &str = "              - remove_on_match:
                  key_matcher: { prefix: x-tpx- }
";

/// The early header mutation block holding [`ACCESS_LOG_STRIP`], for a
/// connection manager that has none yet.
const STRIP_BLOCK: &str = "          early_header_mutation_extensions:
          - name: envoy.http.early_header_mutation.header_mutation
            typed_config:
              '@type': type.googleapis.com/envoy.extensions.http.early_header_mutation.header_mutation.v3.HeaderMutation
              mutations:
";

/// `yaml` with [`ACCESS_LOG`] and [`ACCESS_LOG_STRIP`] on every connection
/// manager. A capturing one already has an early header mutation (it drops
/// the client's `x-request-id`): the strip joins its list.
#[must_use]
pub fn with_access_log(yaml: &str) -> String {
    let idle = idle_timeout();
    let capture = crate::module_capture::early_header_mutation();
    let marker = "\u{0}capturing\u{0}";
    yaml.replace(&format!("{idle}{capture}"), marker)
        .replace(
            &idle,
            &format!("{idle}{ACCESS_LOG}{STRIP_BLOCK}{ACCESS_LOG_STRIP}"),
        )
        .replace(
            marker,
            &format!("{idle}{ACCESS_LOG}{capture}{ACCESS_LOG_STRIP}"),
        )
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
        let managers = y.matches("stream_idle_timeout").count();
        assert_eq!(logged.matches("access_log:").count(), managers);
        assert_eq!(logged.matches("prefix: x-tpx-").count(), managers);
        assert_eq!(
            logged.matches("early_header_mutation_extensions:").count(),
            managers
        );
        for header in ["AUTHORIZATION", "%REQ(X-TENANT", "%REQ(X-API"] {
            assert!(!ACCESS_LOG.to_uppercase().contains(header), "{header}");
        }
    }

    /// A capturing connection manager keeps one early header mutation:
    /// the strip joins the one that drops the client's `x-request-id`.
    #[test]
    fn the_strip_joins_a_capturing_managers_early_mutation() {
        let capture = crate::module_capture::early_header_mutation();
        let y = format!("a:\n{}{capture}b:\n{}", idle_timeout(), idle_timeout());
        let logged = with_access_log(&y);
        assert_eq!(
            logged.matches("early_header_mutation_extensions:").count(),
            2
        );
        assert_eq!(logged.matches("prefix: x-tpx-").count(), 2);
        let first = &logged[..logged.find("b:\n").unwrap()];
        assert!(
            first.contains(&format!("{capture}{ACCESS_LOG_STRIP}")),
            "{first}"
        );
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
        let dedent = |text: &str| {
            let mut block = String::new();
            for l in text.lines() {
                block.push_str(l.strip_prefix("          ").unwrap_or(l));
                block.push('\n');
            }
            block
        };
        let log = dedent(ACCESS_LOG);
        assert!(guide.contains(&format!("```yaml\n{log}```")), "{log}");
        let strip = dedent(&format!("{STRIP_BLOCK}{ACCESS_LOG_STRIP}"));
        assert!(guide.contains(&format!("```yaml\n{strip}```")), "{strip}");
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
