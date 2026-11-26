//! The filter config: the JSON in Envoy's `filter_config`, parsed once per
//! filter config. Parsing is pure; reading the credential files it names is
//! the module's job.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use serde::Deserialize;
use tpx_core::SecretString;
use tpx_route::{PassThrough, PatternError};

/// The filter config as written in `filter_config`. Every field has a
/// default; an unknown field is an error, so a typo fails at load.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct FilterConfig {
    /// The resolver's Unix socket.
    pub resolver_socket: String,
    /// The whole budget for one resolve, in milliseconds.
    pub resolver_deadline_ms: u64,
    /// Entries per cache map.
    pub cache_capacity: usize,
    /// The cap on every cache TTL, in seconds.
    pub cache_ttl_cap_secs: u64,
    /// Request headers that carry a client credential, removed before
    /// forwarding. `authorization` is always removed as well.
    pub credential_headers: Vec<String>,
    /// For each `secret_ref` a grant may name, the file Envoy mounts holding
    /// that turbopuffer key.
    pub credential_files: BTreeMap<String, String>,
    /// The name of the encryption context field in the member injected into
    /// writes (ADR 0008), until turbopuffer publishes its own.
    pub context_field: String,
    /// Add `x-tpx-decision` (route, cache result, region) to responses.
    pub decision_header: bool,
    /// Threads in the module's Tokio runtime.
    pub runtime_threads: usize,
    /// Requests outside the route table that are forwarded with their path
    /// unchanged, under the tenant's grant, instead of answered 404
    /// (ADR 0030). Empty, the default, refuses them all. A rule may never
    /// name a namespace path.
    pub pass_through: Vec<PassThroughRule>,
    /// Capture each captured route on a stream to the bridge, holding the
    /// client until it is spooled (ADR 0031). Absent, nothing is captured
    /// by the filter.
    pub capture: Option<CaptureConfig>,
}

/// The smallest `stream_window_bytes`: the bridge reports reads every 64 KiB
/// (`tpx_bridge::capture::REPORT_EVERY`), so a smaller window would stall.
pub const MIN_STREAM_WINDOW: u64 = 64 << 10;

/// The `capture` block: where captured writes go, and how long and how
/// much they may wait for the bridge.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct CaptureConfig {
    /// The bridge's Envoy cluster.
    pub cluster: String,
    /// How long a captured request may wait for the bridge to take it, from
    /// when it is routed, before it is answered 503 `capture_unavailable`.
    pub admit_timeout_ms: u64,
    /// Per worker, the charges of admitted captured requests not yet
    /// acknowledged: each its `content-length`, at most
    /// `stream_window_bytes`.
    pub max_unacked_bytes: u64,
    /// Per stream, the body bytes sent to the bridge and not yet read by it
    /// before the client's body is held.
    pub stream_window_bytes: u64,
}

impl Default for CaptureConfig {
    fn default() -> Self {
        Self {
            cluster: "tpx_bridge".into(),
            admit_timeout_ms: 5_000,
            max_unacked_bytes: 64 << 20,
            stream_window_bytes: 4 << 20,
        }
    }
}

/// The capture settings the filter reads per request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Capture {
    /// The bridge's cluster.
    pub cluster: Box<str>,
    /// From a request's routing to its 503.
    pub admit_timeout: Duration,
    /// The per-worker budget.
    pub max_unacked_bytes: u64,
    /// The per-stream window.
    pub stream_window_bytes: u64,
}

/// One `pass_through` entry: a method and a path pattern, either an exact
/// path or a prefix ending in `/*`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PassThroughRule {
    /// The HTTP method, uppercase.
    pub method: String,
    /// `/v1/billing`, or `/v1/billing/*` for one or more further segments.
    pub path: String,
}

impl Default for FilterConfig {
    fn default() -> Self {
        Self {
            resolver_socket: "/run/tpx/resolver.sock".into(),
            resolver_deadline_ms: 50,
            cache_capacity: 100_000,
            cache_ttl_cap_secs: 300,
            credential_headers: Vec::new(),
            credential_files: BTreeMap::new(),
            context_field: "encryption_context".into(),
            decision_header: false,
            runtime_threads: 1,
            pass_through: Vec::new(),
            capture: None,
        }
    }
}

/// Why a filter config was refused. Never carries a credential.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConfigError {
    /// Not JSON, a wrong type or an unknown field.
    #[error("filter config: {0}")]
    Json(String),
    /// A field out of range.
    #[error("filter config: {0}")]
    Invalid(&'static str),
    /// A `pass_through` rule that is malformed or names a namespace path.
    #[error("filter config: {0}")]
    PassThrough(#[from] PatternError),
}

/// Lowercase token characters: what an HTTP/2 header name may hold.
fn is_header_name(s: &str) -> bool {
    !s.is_empty()
        && s.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || b"!#$%&'*+-.^_`|~".contains(&b)
        })
}

/// A context field name the injected member can hold: no escaping needed,
/// and not one of the member's own fields.
fn is_context_field(s: &str) -> bool {
    s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') && s != "mode" && s != "key_name"
}

impl FilterConfig {
    /// Parse and check `bytes`. Empty input means every default.
    ///
    /// # Errors
    ///
    /// [`ConfigError`] for bad JSON, an unknown field, a zero deadline,
    /// capacity, TTL cap or thread count, a credential header that is not a
    /// lowercase header name, a context field the member cannot hold, a
    /// `pass_through` rule that is malformed or names a namespace path, or
    /// a `capture` block with no cluster or a zero limit.
    pub fn parse(bytes: &[u8]) -> Result<Self, ConfigError> {
        let config: Self = if bytes.iter().all(u8::is_ascii_whitespace) {
            Self::default()
        } else {
            serde_json::from_slice(bytes).map_err(|e| ConfigError::Json(e.to_string()))?
        };
        if config.resolver_deadline_ms == 0 {
            return Err(ConfigError::Invalid("resolver_deadline_ms must be above 0"));
        }
        if config.cache_capacity == 0 || config.cache_ttl_cap_secs == 0 {
            return Err(ConfigError::Invalid(
                "cache_capacity and cache_ttl_cap_secs must be above 0",
            ));
        }
        if config.runtime_threads == 0 {
            return Err(ConfigError::Invalid("runtime_threads must be above 0"));
        }
        if !config.credential_headers.iter().all(|h| is_header_name(h)) {
            return Err(ConfigError::Invalid(
                "credential_headers must be lowercase header names",
            ));
        }
        if config.resolver_socket.is_empty() || config.context_field.is_empty() {
            return Err(ConfigError::Invalid(
                "resolver_socket and context_field must not be empty",
            ));
        }
        if !is_context_field(&config.context_field) {
            return Err(ConfigError::Invalid(
                "context_field must be ASCII letters, digits or `_`, and not `mode` or `key_name`",
            ));
        }
        if let Some(c) = &config.capture
            && (c.cluster.is_empty()
                || c.admit_timeout_ms == 0
                || c.max_unacked_bytes == 0
                || c.stream_window_bytes < MIN_STREAM_WINDOW)
        {
            return Err(ConfigError::Invalid(
                "capture needs a cluster, limits above 0 and a 64 KiB window or more",
            ));
        }
        config.pass_through_table()?;
        Ok(config)
    }

    fn pass_through_table(&self) -> Result<PassThrough, PatternError> {
        PassThrough::new(
            self.pass_through
                .iter()
                .map(|r| (r.method.as_str(), r.path.as_str())),
        )
    }

    /// The resolve deadline.
    #[must_use]
    pub fn resolver_deadline(&self) -> Duration {
        Duration::from_millis(self.resolver_deadline_ms)
    }

    /// The cache TTL cap.
    #[must_use]
    pub fn cache_ttl_cap(&self) -> Duration {
        Duration::from_secs(self.cache_ttl_cap_secs)
    }

    /// What the request path needs at run time, with the keys the module
    /// read from [`FilterConfig::credential_files`].
    #[must_use]
    pub fn settings(&self, credentials: HashMap<String, SecretString>) -> Settings {
        let mut strip: Vec<Box<str>> = vec!["authorization".into()];
        for h in &self.credential_headers {
            if !strip.iter().any(|s| **s == **h) {
                strip.push(h.as_str().into());
            }
        }
        Settings {
            strip,
            credentials,
            decision_header: self.decision_header,
            context_field: self.context_field.as_str().into(),
            // `parse` checked the rules; a config built another way that
            // fails them passes nothing through.
            pass_through: self.pass_through_table().unwrap_or_default(),
            capture: self.capture.as_ref().map(|c| Capture {
                cluster: c.cluster.as_str().into(),
                admit_timeout: Duration::from_millis(c.admit_timeout_ms),
                max_unacked_bytes: c.max_unacked_bytes,
                stream_window_bytes: c.stream_window_bytes,
            }),
        }
    }
}

/// The run-time settings the filter reads per request.
#[derive(Debug, Clone, Default)]
pub struct Settings {
    /// Request headers removed before forwarding: `authorization` first,
    /// then every configured credential header.
    pub strip: Vec<Box<str>>,
    /// The turbopuffer key for each `secret_ref`.
    pub credentials: HashMap<String, SecretString>,
    /// Add `x-tpx-decision` to responses.
    pub decision_header: bool,
    /// The encryption context field name, checked at load.
    pub context_field: Box<str>,
    /// The `pass_through` rules, checked at load (ADR 0030).
    pub pass_through: PassThrough,
    /// Capture on a stream to the bridge (ADR 0031), when configured.
    pub capture: Option<Capture>,
}

#[cfg(test)]
mod tests {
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
        let c =
            FilterConfig::parse(br#"{"capture":{"cluster":"b","admit_timeout_ms":7}}"#).unwrap();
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
}
