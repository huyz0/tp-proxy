//! Configuration from the environment, read once at startup.

use std::net::SocketAddr;
use std::time::Duration;

/// How the mock behaves. Every field has a default, so an empty environment
/// is a valid configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// `MOCK_LISTEN`, default `0.0.0.0:8080`.
    pub listen: SocketAddr,
    /// `MOCK_LATENCY_MS`, default 0: added before every turbopuffer route
    /// answers, for perf runs with a known upstream latency.
    pub latency: Duration,
    /// `MOCK_CONTEXT_FIELD`, default `encryption_context`: the name of the
    /// encryption context field inside a customer-managed `encryption` object.
    pub context_field: String,
    /// `MOCK_SINK=1`, default off: every turbopuffer route reads its body
    /// and answers 200 with a fixed small body, without validating,
    /// storing or recording it, so a capacity run measures the proxy and
    /// not the mock.
    pub sink: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            listen: SocketAddr::from(([0, 0, 0, 0], 8080)),
            latency: Duration::ZERO,
            context_field: "encryption_context".to_owned(),
            sink: false,
        }
    }
}

impl Config {
    /// Read the configuration through `get`, normally `std::env::var`.
    ///
    /// # Errors
    ///
    /// A variable that is set but does not parse, naming it.
    pub fn from_env(get: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let mut c = Self::default();
        if let Some(v) = get("MOCK_LISTEN") {
            c.listen = v
                .parse()
                .map_err(|e| format!("MOCK_LISTEN={v:?} is not host:port: {e}"))?;
        }
        if let Some(v) = get("MOCK_LATENCY_MS") {
            let ms: u64 = v
                .parse()
                .map_err(|e| format!("MOCK_LATENCY_MS={v:?} is not milliseconds: {e}"))?;
            c.latency = Duration::from_millis(ms);
        }
        if let Some(v) = get("MOCK_CONTEXT_FIELD") {
            if v.is_empty() || v == "mode" || v == "key_name" {
                return Err(format!("MOCK_CONTEXT_FIELD={v:?} must name a new field"));
            }
            c.context_field = v;
        }
        if let Some(v) = get("MOCK_SINK") {
            c.sink = match v.as_str() {
                "1" => true,
                "0" => false,
                _ => return Err(format!("MOCK_SINK={v:?} must be 1 or 0")),
            };
        }
        Ok(c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |k| {
            pairs
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| (*v).to_owned())
        }
    }

    #[test]
    fn empty_environment_gives_the_defaults() {
        assert_eq!(Config::from_env(env(&[])).unwrap(), Config::default());
    }

    #[test]
    fn every_variable_is_read() {
        let c = Config::from_env(env(&[
            ("MOCK_LISTEN", "127.0.0.1:9000"),
            ("MOCK_LATENCY_MS", "5"),
            ("MOCK_CONTEXT_FIELD", "ctx"),
            ("MOCK_SINK", "1"),
        ]))
        .unwrap();
        assert!(c.sink);
        assert_eq!(c.listen.port(), 9000);
        assert_eq!(c.latency, Duration::from_millis(5));
        assert_eq!(c.context_field, "ctx");
    }

    #[test]
    fn bad_values_name_their_variable() {
        for (k, v) in [
            ("MOCK_LISTEN", "nope"),
            ("MOCK_LATENCY_MS", "-1"),
            ("MOCK_CONTEXT_FIELD", "key_name"),
            ("MOCK_SINK", "yes"),
        ] {
            let err = Config::from_env(env(&[(k, v)])).unwrap_err();
            assert!(err.contains(k), "{err}");
        }
    }
}
