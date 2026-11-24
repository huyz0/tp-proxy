//! The config file as written, before validation.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::Deserialize;

use super::{KafkaSettings, OnFailure};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SourceFile {
    pub(super) tenant: Option<String>,
    pub(super) namespaces: Option<BTreeMap<String, String>>,
    pub(super) physical: Option<BTreeMap<String, String>>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct TargetFile {
    pub(super) headers: BTreeMap<String, String>,
    pub(super) secret_headers: BTreeMap<String, PathBuf>,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum StartFile {
    Timestamp(String),
    Offsets(BTreeMap<String, i64>),
    OffsetsFile(PathBuf),
}

#[derive(Deserialize)]
#[serde(untagged)]
pub(super) enum StartOrWord {
    Word(String),
    Start(StartFile),
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct CopiesFile {
    pub(super) enabled: bool,
    pub(super) sources: BTreeMap<String, String>,
}

#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct RetryFile {
    pub(super) initial_ms: u64,
    pub(super) max_ms: u64,
    pub(super) max_attempts: u32,
}

impl Default for RetryFile {
    fn default() -> Self {
        Self {
            initial_ms: 100,
            max_ms: 10_000,
            max_attempts: 20,
        }
    }
}

const fn default_in_flight() -> usize {
    16
}

const fn default_window() -> usize {
    65_536
}

fn default_brokers() -> String {
    "localhost:9092".into()
}

fn default_topic() -> String {
    "tpx.mutations".into()
}

fn default_start() -> StartOrWord {
    StartOrWord::Word("earliest".into())
}

fn default_stop() -> String {
    "now".into()
}

const fn default_on_failure() -> OnFailure {
    OnFailure::Stop
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct JobFile {
    pub(super) job: String,
    #[serde(default = "default_brokers")]
    pub(super) brokers: String,
    #[serde(default = "default_topic")]
    pub(super) topic: String,
    #[serde(default)]
    pub(super) kafka: KafkaSettings,
    pub(super) proxy: String,
    pub(super) source: SourceFile,
    #[serde(default)]
    pub(super) target: TargetFile,
    #[serde(default = "default_start")]
    pub(super) start: StartOrWord,
    #[serde(default = "default_stop")]
    pub(super) stop: String,
    #[serde(default)]
    pub(super) copies: CopiesFile,
    #[serde(default = "default_on_failure")]
    pub(super) on_failure: OnFailure,
    #[serde(default)]
    pub(super) rate_per_second: Option<f64>,
    #[serde(default = "default_in_flight")]
    pub(super) max_in_flight: usize,
    #[serde(default)]
    pub(super) retry: RetryFile,
    #[serde(default = "default_window")]
    pub(super) dedupe_window: usize,
    #[serde(default)]
    pub(super) report: Option<PathBuf>,
}

/// The `offsets` output, which is also a valid `start.offsets_file`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct OffsetsOutput {
    pub(super) offsets: BTreeMap<String, i64>,
}
