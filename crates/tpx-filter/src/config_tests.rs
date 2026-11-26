//! The filter config's parsing and settings.

use super::*;

/// The ext_proc service config the user guide shows (P12-AC5) parses,
/// and names the same key file as the module's deploy bootstraps.
#[test]
fn the_guide_extproc_config_parses() {
    let c = FilterConfig::parse(include_bytes!("../../../deploy/extproc/config.json")).unwrap();
    assert_eq!(c.credential_files["tpuf-prod"], "/etc/tpx/keys/tpuf-prod");
}

#[test]
fn empty_is_every_default() {
    let c = FilterConfig::parse(b"  ").unwrap();
    assert_eq!(c, FilterConfig::default());
    assert_eq!(c.resolver_deadline(), Duration::from_millis(50));
    assert_eq!(c.cache_ttl_cap(), Duration::from_mins(5));
    assert_eq!(c.runtime_threads, 1);
    let s = c.settings(HashMap::new());
    assert_eq!(&*s.context_field, "encryption_context");
    assert!(s.pass_through.is_empty());
    assert_eq!(s.capture, None);
    let c = FilterConfig::parse(br#"{"context_field":"Context_2"}"#).unwrap();
    assert_eq!(&*c.settings(HashMap::new()).context_field, "Context_2");
}

#[test]
fn fields_parse_and_settings_strip_authorization_first() {
    let c = FilterConfig::parse(
        br#"{"resolver_socket":"/s","resolver_deadline_ms":20,"credential_headers":["x-api-key","authorization"],
             "credential_files":{"tpuf-local":"/etc/tpx/key"},"decision_header":true,"runtime_threads":2}"#,
    )
    .unwrap();
    assert_eq!(c.resolver_socket, "/s");
    assert_eq!(c.credential_files["tpuf-local"], "/etc/tpx/key");
    let s = c.settings(HashMap::new());
    let strip: Vec<_> = s.strip.iter().map(|h| &**h).collect();
    assert_eq!(strip, ["authorization", "x-api-key"]);
    assert!(s.decision_header);
}

#[test]
fn a_capture_block_takes_its_defaults() {
    let c = FilterConfig::parse(br#"{"capture":{}}"#).unwrap();
    let s = c.settings(HashMap::new()).capture.unwrap();
    assert_eq!(&*s.cluster, "tpx_bridge");
    assert_eq!(s.admit_timeout, Duration::from_secs(5));
    assert_eq!(
        (s.max_unacked_bytes, s.stream_window_bytes),
        (64 << 20, 4 << 20)
    );
    let c = FilterConfig::parse(br#"{"capture":{"cluster":"b","admit_timeout_ms":7}}"#).unwrap();
    let s = c.settings(HashMap::new()).capture.unwrap();
    assert_eq!(
        (&*s.cluster, s.admit_timeout),
        ("b", Duration::from_millis(7))
    );
}

#[test]
fn pass_through_rules_parse_into_the_settings() {
    let c = FilterConfig::parse(
        br#"{"pass_through":[{"method":"GET","path":"/v1/billing"},{"method":"POST","path":"/v1/example/*"}]}"#,
    )
    .unwrap();
    let s = c.settings(HashMap::new());
    assert!(s.pass_through.matches("GET", "/v1/billing?m=11"));
    assert!(s.pass_through.matches("POST", "/v1/example/k1"));
    assert!(!s.pass_through.matches("GET", "/v1/example/k1"));
    // A config that skipped `parse` passes nothing through.
    let mut raw = FilterConfig::default();
    raw.pass_through.push(PassThroughRule {
        method: "GET".into(),
        path: "/v1/namespaces/*".into(),
    });
    assert!(raw.settings(HashMap::new()).pass_through.is_empty());
}

#[test]
fn bad_configs_are_refused_by_name() {
    let bad: &[(&[u8], &str)] = &[
        (b"{", "filter config"),
        (br#"{"nope":1}"#, "unknown field"),
        (br#"{"resolver_deadline_ms":0}"#, "resolver_deadline_ms"),
        (br#"{"cache_capacity":0}"#, "cache_capacity"),
        (br#"{"cache_ttl_cap_secs":0}"#, "cache_capacity"),
        (br#"{"runtime_threads":0}"#, "runtime_threads"),
        (br#"{"credential_headers":["X-Key"]}"#, "lowercase"),
        (br#"{"credential_headers":[""]}"#, "lowercase"),
        (br#"{"resolver_socket":""}"#, "must not be empty"),
        (br#"{"context_field":""}"#, "must not be empty"),
        (br#"{"context_field":"key_name"}"#, "context_field"),
        (br#"{"context_field":"mode"}"#, "context_field"),
        (br#"{"context_field":"a\"b"}"#, "context_field"),
        (br#"{"context_field":"a-b"}"#, "context_field"),
        (br#"{"capture":{"cluster":""}}"#, "capture needs"),
        (br#"{"capture":{"admit_timeout_ms":0}}"#, "capture needs"),
        (br#"{"capture":{"max_unacked_bytes":0}}"#, "capture needs"),
        // Under a report's step, 0 included.
        (br#"{"capture":{"stream_window_bytes":65535}}"#, "capture"),
        (br#"{"capture":{"window":1}}"#, "unknown field"),
        (
            br#"{"pass_through":[{"method":"GET","path":"/v1/namespaces/*"}]}"#,
            "names a namespace path",
        ),
        (
            br#"{"pass_through":[{"method":"get","path":"/v1/billing"}]}"#,
            "uppercase HTTP method",
        ),
        (
            br#"{"pass_through":[{"method":"GET","path":"/v1/../x"}]}"#,
            "must start with",
        ),
        (
            br#"{"pass_through":[{"method":"GET","path":"/v1/x","region":"b"}]}"#,
            "unknown field",
        ),
    ];
    for (input, want) in bad {
        let err = FilterConfig::parse(input).unwrap_err().to_string();
        assert!(err.contains(want), "{err}");
    }
}
