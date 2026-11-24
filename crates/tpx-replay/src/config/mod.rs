//! The job config (`tpx-replay --config <path>`): JSON, every field but
//! `job`, `proxy` and `source` defaulted, unknown fields refused. No field
//! takes a turbopuffer key: the proxy holds those (ADR 0013). A client
//! token for the target goes in a file named by `target.secret_headers`,
//! so the config itself holds nothing secret.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::Deserialize;
use tpx_core::{LogicalNamespace, PhysicalNamespace, SecretString, TenantId};

/// Why a config was refused. Messages name fields and paths, never a
/// header value.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ConfigError {
    /// Not JSON of the expected shape.
    #[error("config: {0}")]
    Json(String),
    /// A field is present but not valid.
    #[error("config: {field}: {why}")]
    Invalid {
        /// The field, dotted.
        field: String,
        /// What is wrong with it.
        why: String,
    },
    /// A file the config names could not be read.
    #[error("config: {path}: {why}")]
    File {
        /// The file.
        path: String,
        /// The I/O error.
        why: String,
    },
}

/// Which records a job replays, and the target namespace for each.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selector {
    /// Records of `tenant` whose logical namespace is a key of `namespaces`.
    Logical {
        /// The source tenant.
        tenant: TenantId,
        /// Source logical namespace to target logical namespace.
        namespaces: BTreeMap<LogicalNamespace, LogicalNamespace>,
    },
    /// Records whose physical namespace is a key of `namespaces`.
    Physical {
        /// Source physical namespace to target logical namespace.
        namespaces: BTreeMap<PhysicalNamespace, LogicalNamespace>,
    },
}

/// Where a job with no committed offsets begins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Start {
    /// The oldest record the topic holds.
    Earliest,
    /// The first record at or after this time (Kafka's record timestamp).
    Timestamp(SystemTime),
    /// These offsets; partitions not named begin at the earliest.
    Offsets(BTreeMap<i32, i64>),
}

/// Where a job stops.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stop {
    /// At the end offsets read when the job starts.
    Now,
    /// Never, until signalled.
    Follow,
}

/// What a failed record does to the job.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OnFailure {
    /// Stop; the record stays uncommitted, so a restart begins at it.
    Stop,
    /// Report it and go on.
    Skip,
}

/// Backoff for retried sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Retry {
    /// The first wait.
    pub initial: Duration,
    /// The longest wait, before `retry-after`.
    pub max: Duration,
    /// Sends per record, at most, the first included.
    pub max_attempts: u32,
}

/// The target: who the replayer is to the proxy.
#[derive(Clone)]
pub struct Target {
    /// Identity headers whose values sit in the config.
    pub headers: Vec<(String, String)>,
    /// Identity headers whose values were read from files.
    pub secret_headers: Vec<(String, SecretString)>,
}

impl fmt::Debug for Target {
    // A header value can be a client token: names only.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Target")
            .field(
                "headers",
                &self.headers.iter().map(|(n, _)| n).collect::<Vec<_>>(),
            )
            .field(
                "secret_headers",
                &self
                    .secret_headers
                    .iter()
                    .map(|(n, _)| n)
                    .collect::<Vec<_>>(),
            )
            .finish()
    }
}

/// The copy opt-in.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Copies {
    /// Replay records that depend on source state.
    pub enabled: bool,
    /// Physical copy source to the logical name the target knows it by.
    pub sources: BTreeMap<PhysicalNamespace, LogicalNamespace>,
}

/// Extra `librdkafka` settings; `Debug` names keys, never values, since
/// one can be a SASL password.
#[derive(Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(transparent)]
pub struct KafkaSettings(pub BTreeMap<String, String>);

impl fmt::Debug for KafkaSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_set().entries(self.0.keys()).finish()
    }
}

/// A parsed job.
#[derive(Debug, Clone)]
pub struct Job {
    /// The job's name; the consumer group is [`Job::group`].
    pub job: String,
    /// `bootstrap.servers`.
    pub brokers: String,
    /// The capture topic.
    pub topic: String,
    /// Extra consumer settings.
    pub kafka: KafkaSettings,
    /// `host:port` of the proxy listener.
    pub proxy: String,
    /// Which records, and their targets.
    pub source: Selector,
    /// The target identity.
    pub target: Target,
    /// Where a new job begins.
    pub start: Start,
    /// Where it stops.
    pub stop: Stop,
    /// The copy opt-in.
    pub copies: Copies,
    /// What a failure does.
    pub on_failure: OnFailure,
    /// Records started per second, at most.
    pub rate_per_second: Option<f64>,
    /// Namespaces sent to at once.
    pub max_in_flight: usize,
    /// Backoff.
    pub retry: Retry,
    /// Recent request ids remembered.
    pub dedupe_window: usize,
    /// The report file, or stdout.
    pub report: Option<PathBuf>,
}

/// The most namespaces in flight a job may ask for.
pub const MAX_IN_FLIGHT: usize = 1024;

/// Reads the files a config names: injected, so parsing is testable
/// without a filesystem.
pub trait Files {
    /// The contents of `path`.
    ///
    /// # Errors
    ///
    /// The file cannot be read; the message is the I/O error.
    fn read(&self, path: &Path) -> Result<Vec<u8>, String>;
}

/// The real filesystem.
#[derive(Debug, Clone, Copy, Default)]
pub struct Disk;

impl Files for Disk {
    fn read(&self, path: &Path) -> Result<Vec<u8>, String> {
        std::fs::read(path).map_err(|e| e.to_string())
    }
}

mod file;
mod parse;

use file::JobFile;
use parse::{copies, invalid, job_name, proxy, selector, start, target};

impl Job {
    /// Parse `text`, reading the files it names through `files`.
    ///
    /// # Errors
    ///
    /// Not the expected JSON, an invalid field, or an unreadable file.
    pub fn parse_with(text: &str, files: &dyn Files) -> Result<Self, ConfigError> {
        let f: JobFile =
            serde_json::from_str(text).map_err(|e| ConfigError::Json(e.to_string()))?;
        job_name(&f.job)?;
        let stop = match f.stop.as_str() {
            "now" => Stop::Now,
            "follow" => Stop::Follow,
            other => {
                return Err(invalid(
                    "stop",
                    format!("{other:?}: expected \"now\" or \"follow\""),
                ));
            }
        };
        if let Some(r) = f.rate_per_second
            && !(r.is_finite() && r > 0.0)
        {
            return Err(invalid("rate_per_second", "a positive number, or null"));
        }
        if !(1..=MAX_IN_FLIGHT).contains(&f.max_in_flight) {
            return Err(invalid("max_in_flight", format!("1 to {MAX_IN_FLIGHT}")));
        }
        if f.retry.max_attempts == 0
            || f.retry.initial_ms == 0
            || f.retry.max_ms < f.retry.initial_ms
        {
            return Err(invalid(
                "retry",
                "max_attempts and initial_ms above 0, max_ms at least initial_ms",
            ));
        }
        if f.dedupe_window == 0 {
            return Err(invalid("dedupe_window", "at least 1"));
        }
        if f.brokers.is_empty() || f.topic.is_empty() {
            return Err(invalid("brokers", "brokers and topic must not be empty"));
        }
        Ok(Self {
            job: f.job,
            brokers: f.brokers,
            topic: f.topic,
            kafka: f.kafka,
            proxy: proxy(&f.proxy)?,
            source: selector(f.source)?,
            target: target(f.target, files)?,
            start: start(f.start, files)?,
            stop,
            copies: copies(&f.copies)?,
            on_failure: f.on_failure,
            rate_per_second: f.rate_per_second,
            max_in_flight: f.max_in_flight,
            retry: Retry {
                initial: Duration::from_millis(f.retry.initial_ms),
                max: Duration::from_millis(f.retry.max_ms),
                max_attempts: f.retry.max_attempts,
            },
            dedupe_window: f.dedupe_window,
            report: f.report,
        })
    }

    /// Read and parse the config at `path`.
    ///
    /// # Errors
    ///
    /// As [`Job::parse_with`], or `path` cannot be read.
    pub fn load(path: &Path) -> Result<Self, ConfigError> {
        let text = std::fs::read_to_string(path).map_err(|e| ConfigError::File {
            path: path.display().to_string(),
            why: e.to_string(),
        })?;
        Self::parse_with(&text, &Disk)
    }

    /// The consumer group whose committed offsets are this job's checkpoint.
    #[must_use]
    pub fn group(&self) -> String {
        format!("tpx-replay.{}", self.job)
    }
}

#[cfg(test)]
mod tests;
