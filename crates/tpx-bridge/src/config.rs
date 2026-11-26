//! The bridge's config file (`tpx-bridge --config <path>`), JSON with
//! defaults for everything but nothing secret: the brokers' and the
//! object stores' credentials come from the environment, as their clients
//! read them.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use serde::Deserialize;

use crate::claim::ClaimConfig;
use crate::join::Limits;
use crate::kafka::{KafkaConfig, Settings};
use crate::spool::Options;

/// Where claim-checked bodies go, as written in the file.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase", deny_unknown_fields)]
pub enum ClaimFile {
    /// `{"kind":"local","dir":...}`.
    Local {
        /// The directory.
        dir: PathBuf,
    },
    /// `{"kind":"s3","bucket":...,"prefix":...}`.
    S3 {
        /// The bucket.
        bucket: String,
        /// Object name prefix.
        #[serde(default)]
        prefix: String,
    },
    /// `{"kind":"gcs","bucket":...,"prefix":...}`.
    Gcs {
        /// The bucket.
        bucket: String,
        /// Object name prefix.
        #[serde(default)]
        prefix: String,
    },
}

/// The config file.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// The filter's capture streams (HTTP/2). Loopback by default: the
    /// bridge trusts what a capture stream says about its tenant, so only
    /// Envoy on the same host may reach it (P14, C3 of the review).
    pub mirror_listen: SocketAddr,
    /// `/metrics`, `/live` and `/ready`.
    pub admin_listen: SocketAddr,
    /// The spool directory.
    pub spool_dir: PathBuf,
    /// `bootstrap.servers`.
    pub brokers: String,
    /// The main topic.
    pub topic: String,
    /// The dead-letter topic.
    pub dead_letter_topic: String,
    /// Bodies over this go to the claim-check store.
    pub inline_cap_bytes: usize,
    /// A capture body over this is dropped (`body_too_large`). The
    /// default is turbopuffer's own write limit, 512 MB (M11 of the
    /// review), so a write turbopuffer applies is never too large to
    /// capture; the claim check streams it.
    pub max_body_bytes: usize,
    /// How long a mirror waits for its outcome, and an outcome for its
    /// mirror.
    pub join_timeout_ms: u64,
    /// Pending mirrors, at most.
    pub max_pending: usize,
    /// Body bytes held by pending mirrors, at most.
    pub max_pending_bytes: usize,
    /// Bytes on disk in the spool, at most.
    pub spool_max_bytes: u64,
    /// A spool segment rolls at this size.
    pub spool_segment_bytes: u64,
    /// `tpx_bridge_gap_alert` is 1 once the gap passes this.
    pub gap_alert_threshold: u64,
    /// Where claim-checked bodies go.
    pub claim_check: ClaimFile,
    /// More `librdkafka` settings (never idempotence or acks).
    pub kafka: Settings,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            mirror_listen: SocketAddr::from(([127, 0, 0, 1], 9090)),
            admin_listen: SocketAddr::from(([0, 0, 0, 0], 9092)),
            spool_dir: "/var/lib/tpx-bridge/spool".into(),
            brokers: "localhost:9092".into(),
            topic: "tpx.mutations".into(),
            dead_letter_topic: "tpx.mutations.dlq".into(),
            inline_cap_bytes: 768 << 10,
            max_body_bytes: 512 << 20,
            join_timeout_ms: 5_000,
            max_pending: 10_000,
            max_pending_bytes: 1 << 30,
            spool_max_bytes: 10 << 30,
            spool_segment_bytes: 64 << 20,
            gap_alert_threshold: 0,
            claim_check: ClaimFile::Local {
                dir: "/var/lib/tpx-bridge/claims".into(),
            },
            kafka: Settings::default(),
        }
    }
}

/// Room for a record's headers beside an inline value of the cap.
const HEADER_ROOM: usize = 64 << 10;

impl Config {
    /// Parse and check a config file.
    ///
    /// # Errors
    ///
    /// Not JSON of this shape, or a bound that makes no sense.
    pub fn parse(text: &str) -> Result<Self, String> {
        let c: Self = serde_json::from_str(text).map_err(|e| format!("config: {e}"))?;
        if c.join_timeout_ms == 0 || c.max_pending == 0 {
            return Err("config: join_timeout_ms and max_pending must be positive".into());
        }
        if c.inline_cap_bytes > c.max_body_bytes {
            return Err("config: inline_cap_bytes is over max_body_bytes".into());
        }
        if c.topic.is_empty() || c.dead_letter_topic.is_empty() || c.topic == c.dead_letter_topic {
            return Err("config: topic and dead_letter_topic must be set and differ".into());
        }
        Ok(c)
    }

    /// The join's bounds.
    #[must_use]
    pub fn limits(&self) -> Limits {
        Limits {
            timeout: Duration::from_millis(self.join_timeout_ms),
            max_pending: self.max_pending,
            max_pending_bytes: self.max_pending_bytes,
        }
    }

    /// The spool's bounds.
    #[must_use]
    pub fn spool(&self) -> Options {
        Options {
            segment_bytes: self.spool_segment_bytes,
            max_bytes: self.spool_max_bytes,
        }
    }

    /// The producer's settings.
    #[must_use]
    pub fn kafka(&self) -> KafkaConfig {
        KafkaConfig {
            brokers: self.brokers.clone(),
            topic: self.topic.clone(),
            dead_letter_topic: self.dead_letter_topic.clone(),
            max_message_bytes: self.inline_cap_bytes + HEADER_ROOM,
            extra: self.kafka.clone(),
        }
    }

    /// The claim-check store.
    #[must_use]
    pub fn claims(&self) -> ClaimConfig {
        match self.claim_check.clone() {
            ClaimFile::Local { dir } => ClaimConfig::Local { dir },
            ClaimFile::S3 { bucket, prefix } => ClaimConfig::S3 { bucket, prefix },
            ClaimFile::Gcs { bucket, prefix } => ClaimConfig::Gcs { bucket, prefix },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// P18-AC4: every write turbopuffer accepts (512 MB) fits under the
    /// bridge's default body limit, so none is applied uncaptured.
    #[test]
    fn p18_ac4_the_default_body_limit_is_turbopuffers() {
        assert_eq!(Config::default().max_body_bytes, 512 << 20);
    }

    #[test]
    fn an_empty_file_is_the_defaults() {
        let c = Config::parse("{}").unwrap();
        assert_eq!(c, Config::default());
        assert_eq!(c.limits().timeout, Duration::from_secs(5));
        assert_eq!(c.kafka().max_message_bytes, (768 << 10) + (64 << 10));
        assert_eq!(c.spool().max_bytes, 10 << 30);
        assert!(c.max_body_bytes >= 512_000_000, "turbopuffer's 512 MB");
        assert_eq!(
            c.claims(),
            ClaimConfig::Local {
                dir: "/var/lib/tpx-bridge/claims".into()
            }
        );
    }

    /// P14-AC6: the capture listener is on loopback unless the operator
    /// names another address, and so is the guide's config.
    #[test]
    fn p14_ac6_capture_streams_are_taken_on_loopback_by_default() {
        let c = Config::parse("{}").unwrap();
        assert!(c.mirror_listen.ip().is_loopback(), "{}", c.mirror_listen);
        let text = include_str!("../../../deploy/bridge/config.json");
        assert!(
            Config::parse(text)
                .unwrap()
                .mirror_listen
                .ip()
                .is_loopback()
        );
        let set = Config::parse(r#"{"mirror_listen":"0.0.0.0:9090"}"#).unwrap();
        assert!(set.mirror_listen.ip().is_unspecified());
    }

    /// The bridge config the user guide shows (P12-AC5) parses.
    #[test]
    fn the_guide_config_parses() {
        let text = include_str!("../../../deploy/bridge/config.json");
        let c = Config::parse(text).unwrap();
        assert_eq!(c.kafka().topic, "tpx.mutations");
        assert!(matches!(c.claims(), ClaimConfig::S3 { .. }));
    }

    #[test]
    fn every_store_kind_parses() {
        let c = Config::parse(
            r#"{"brokers":"rp:9092","claim_check":{"kind":"s3","bucket":"b","prefix":"p/"},
                "kafka":{"client.id":"bridge-1"},"join_timeout_ms":100}"#,
        )
        .unwrap();
        assert_eq!(
            c.claims(),
            ClaimConfig::S3 {
                bucket: "b".into(),
                prefix: "p/".into()
            }
        );
        assert_eq!(c.kafka().extra.0["client.id"], "bridge-1");
        assert_eq!(c.kafka().brokers, "rp:9092");
        let g = Config::parse(r#"{"claim_check":{"kind":"gcs","bucket":"b"}}"#).unwrap();
        assert_eq!(
            g.claims(),
            ClaimConfig::Gcs {
                bucket: "b".into(),
                prefix: String::new()
            }
        );
    }

    #[test]
    fn bad_files_are_refused() {
        for (text, want) in [
            ("[", "config:"),
            (r#"{"nope":1}"#, "unknown field"),
            (r#"{"join_timeout_ms":0}"#, "positive"),
            (r#"{"max_pending":0}"#, "positive"),
            (
                r#"{"inline_cap_bytes":10,"max_body_bytes":5}"#,
                "inline_cap",
            ),
            (r#"{"topic":"a","dead_letter_topic":"a"}"#, "differ"),
            (r#"{"topic":""}"#, "differ"),
            (r#"{"claim_check":{"kind":"ftp"}}"#, "config:"),
        ] {
            let e = Config::parse(text).unwrap_err();
            assert!(e.contains(want), "{text}: {e}");
        }
    }
}
