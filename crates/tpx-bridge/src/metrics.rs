//! The bridge's counters and gauges, exported as Prometheus text on the
//! admin port. Labels are bounded: a route, a reason or a status class,
//! never a tenant or a namespace (docs/standards/observability.md).

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::{Mutex, PoisonError};

/// A counter's name and its rendered labels, `route="write",class="2xx"`.
type Key = (&'static str, String);

fn labels(pairs: &[(&str, &str)]) -> String {
    pairs
        .iter()
        .map(|(k, v)| format!("{k}=\"{v}\""))
        .collect::<Vec<_>>()
        .join(",")
}

/// The metric families the bridge exports, with their help text.
pub const FAMILIES: &[(&str, &str, &str)] = &[
    (
        "tpx_bridge_outcomes_total",
        "counter",
        "Outcomes of captured routes, from capture streams or the access log, by route and status class.",
    ),
    (
        "tpx_bridge_published_total",
        "counter",
        "Records Kafka acknowledged on the main topic, by route.",
    ),
    (
        "tpx_bridge_dropped_total",
        "counter",
        "Mirrors not published, by reason.",
    ),
    (
        "tpx_bridge_refused_total",
        "counter",
        "Capture streams refused at their headers, before the write was applied, by reason; the filter retries them.",
    ),
    (
        "tpx_bridge_dead_letters_total",
        "counter",
        "Records Kafka acknowledged on the dead-letter topic, by reason.",
    ),
    (
        "tpx_bridge_gap_total",
        "counter",
        "Successful captured writes whose record was never built, by route.",
    ),
    (
        "tpx_bridge_capture_streams_total",
        "counter",
        "Capture streams the join took (ADR 0031).",
    ),
    (
        "tpx_bridge_capture_acks_total",
        "counter",
        "Acknowledgements sent on capture streams, by ack: spooled or failed.",
    ),
    (
        "tpx_bridge_spooled_bytes",
        "gauge",
        "Bytes in the spool not yet released.",
    ),
    (
        "tpx_bridge_unacked",
        "gauge",
        "Records in the spool Kafka has not acknowledged.",
    ),
    (
        "tpx_bridge_pending",
        "gauge",
        "Mirrors waiting in the join.",
    ),
    (
        "tpx_bridge_gap_alert",
        "gauge",
        "1 when the gap total is over the configured threshold.",
    ),
];

/// The registry. Every family in [`FAMILIES`] is exported, at zero until
/// something counts.
#[derive(Debug, Default)]
pub struct Metrics {
    counters: Mutex<BTreeMap<Key, u64>>,
    gauges: Mutex<BTreeMap<&'static str, u64>>,
}

impl Metrics {
    /// Add `n` to `name{labels}`.
    pub fn add(&self, name: &'static str, pairs: &[(&str, &str)], n: u64) {
        *self
            .counters
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry((name, labels(pairs)))
            .or_default() += n;
    }

    /// Add one.
    pub fn inc(&self, name: &'static str, pairs: &[(&str, &str)]) {
        self.add(name, pairs, 1);
    }

    /// Count one gap on `route`, and raise `tpx_bridge_gap_alert` once the
    /// total passes `threshold`. True only on the gap that raised it, so
    /// the caller logs once.
    pub fn gap(&self, route: &'static str, threshold: u64) -> bool {
        self.inc("tpx_bridge_gap_total", &[("route", route)]);
        let over = self.total("tpx_bridge_gap_total") > threshold;
        let raised = over && self.gauge("tpx_bridge_gap_alert") == 0;
        if raised {
            self.set("tpx_bridge_gap_alert", 1);
        }
        raised
    }

    /// Set a gauge.
    pub fn set(&self, name: &'static str, v: u64) {
        self.gauges
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(name, v);
    }

    /// One counter's value.
    #[must_use]
    pub fn get(&self, name: &str, pairs: &[(&str, &str)]) -> u64 {
        let want = labels(pairs);
        self.counters
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .find(|((n, l), _)| *n == name && *l == want)
            .map_or(0, |(_, c)| *c)
    }

    /// The sum of a counter over its labels.
    #[must_use]
    pub fn total(&self, name: &str) -> u64 {
        self.counters
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .filter(|((n, _), _)| *n == name)
            .map(|(_, c)| *c)
            .sum()
    }

    /// One gauge's value.
    #[must_use]
    pub fn gauge(&self, name: &str) -> u64 {
        self.gauges
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(name)
            .copied()
            .unwrap_or(0)
    }

    /// Prometheus text exposition.
    #[must_use]
    pub fn render(&self) -> String {
        let counters = self.counters.lock().unwrap_or_else(PoisonError::into_inner);
        let gauges = self.gauges.lock().unwrap_or_else(PoisonError::into_inner);
        let mut out = String::new();
        for (name, kind, help) in FAMILIES {
            let _ = writeln!(out, "# HELP {name} {help}\n# TYPE {name} {kind}");
            if *kind == "gauge" {
                let _ = writeln!(out, "{name} {}", gauges.get(name).copied().unwrap_or(0));
                continue;
            }
            let mut any = false;
            for ((n, l), c) in counters.iter().filter(|((n, _), _)| n == name) {
                let _ = writeln!(out, "{n}{{{l}}} {c}");
                any = true;
            }
            if !any {
                let _ = writeln!(out, "{name} 0");
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_family_is_exported_and_counts_add_up() {
        let m = Metrics::default();
        let empty = m.render();
        for (name, kind, _) in FAMILIES {
            assert!(empty.contains(&format!("# TYPE {name} {kind}")), "{name}");
        }
        m.inc("tpx_bridge_dropped_total", &[("reason", "status")]);
        m.add("tpx_bridge_dropped_total", &[("reason", "status")], 2);
        m.inc("tpx_bridge_dropped_total", &[("reason", "overflow")]);
        m.inc(
            "tpx_bridge_outcomes_total",
            &[("route", "write"), ("class", "2xx")],
        );
        m.set("tpx_bridge_spooled_bytes", 42);
        let text = m.render();
        assert!(
            text.contains("tpx_bridge_dropped_total{reason=\"status\"} 3\n"),
            "{text}"
        );
        assert!(text.contains("tpx_bridge_spooled_bytes 42\n"), "{text}");
        assert!(text.contains("tpx_bridge_published_total 0\n"), "{text}");
        assert!(
            text.contains("tpx_bridge_outcomes_total{route=\"write\",class=\"2xx\"} 1\n"),
            "{text}"
        );
        assert_eq!(
            m.get("tpx_bridge_dropped_total", &[("reason", "status")]),
            3
        );
        assert_eq!(m.get("tpx_bridge_dropped_total", &[("reason", "x")]), 0);
        assert_eq!(m.total("tpx_bridge_dropped_total"), 4);
        assert_eq!(m.total("tpx_bridge_outcomes_total"), 1);
        assert_eq!(m.gauge("tpx_bridge_spooled_bytes"), 42);
        assert_eq!(m.gauge("tpx_bridge_pending"), 0);
    }

    #[test]
    fn the_gap_alert_rises_once_past_the_threshold() {
        let m = Metrics::default();
        assert!(!m.gap("write", 2) && !m.gap("delete_namespace", 2));
        assert_eq!(m.gauge("tpx_bridge_gap_alert"), 0);
        assert!(m.gap("write", 2), "the third gap passes 2");
        assert!(!m.gap("write", 2), "raised once");
        assert_eq!(m.gauge("tpx_bridge_gap_alert"), 1);
        assert_eq!(m.get("tpx_bridge_gap_total", &[("route", "write")]), 3);
        assert!(Metrics::default().gap("write", 0), "0 alerts on the first");
    }
}
