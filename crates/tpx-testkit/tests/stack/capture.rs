//! Helpers for the `capture` Docker tier (P09): reading records back with
//! `rpk` inside the Redpanda container, the bridge's counters, and the
//! credential scan AC3 and its prove-mode control share.

use std::fmt::Write as _;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::{Semaphore, SemaphorePermit};
use tpx_core::Route;
use tpx_core::capture::CaptureRecord;
use tpx_testkit::containers::wait_until;
use tpx_testkit::services::{BRIDGE_ADMIN_PORT, bridge, redpanda};
use tpx_testkit::{Network, Running, assert_absent, start};

use super::{Backend, CLIENT_TOKEN, Stack, UPSTREAM_KEY, up_configured};

/// The main topic and the dead-letter topic, as the bridge defaults them.
pub const TOPIC: &str = "tpx.mutations";
pub const DLQ: &str = "tpx.mutations.dlq";

/// The port of the module listener that does not capture.
pub const NOCAPTURE_PORT: u16 = 10002;

/// Start the module stack with capture on: Redpanda, the bridge reading
/// `bridge_config` (its `brokers` filled in), Envoy mirroring captured
/// routes to it, and a second listener on [`NOCAPTURE_PORT`] without. The
/// ext_proc backend does not capture (P09 is the module's).
pub async fn up_capturing(test: &str, bridge_config: Value) -> Stack {
    up_configured(
        Backend::Module,
        test,
        false,
        false,
        Some(bridge_config),
        &super::Tuning::default(),
    )
    .await
}

/// Redpanda, and the bridge reading `config` with Redpanda as its broker.
pub(super) async fn capture_services(net: &Network, mut config: Value) -> (Running, Running) {
    let rp = start(redpanda(), net).await.unwrap();
    config["brokers"] = Value::String(rp.internal_addr());
    let b = start(bridge(&config.to_string()), net).await.unwrap();
    (rp, b)
}

/// A tenant with a full grant in region `b` (the mock), so writes carry
/// the injected `encryption`.
pub const TENANT: &str = "region-b-acme";

/// Each stack runs its own Redpanda; three at once is plenty for one host.
const SLOT_COUNT: u32 = 3;
static SLOTS: Semaphore = Semaphore::const_new(SLOT_COUNT as usize);

/// A stack with the host to itself, for a measurement.
pub async fn capturing_alone(test: &str) -> (Stack, SemaphorePermit<'static>) {
    let slots = SLOTS.acquire_many(SLOT_COUNT).await.unwrap();
    (
        up_capturing(test, json!({"join_timeout_ms": 2000})).await,
        slots,
    )
}

pub async fn capturing(test: &str) -> (Stack, SemaphorePermit<'static>) {
    capturing_with(test, json!({"join_timeout_ms": 2000})).await
}

/// A capture stack whose bridge reads `bridge_config`, holding one slot.
pub async fn capturing_with(test: &str, bridge_config: Value) -> (Stack, SemaphorePermit<'static>) {
    let slot = SLOTS.acquire().await.unwrap();
    (up_capturing(test, bridge_config).await, slot)
}

pub fn physical(ns: &str) -> String {
    format!("t_{TENANT}__{ns}")
}

pub async fn write(s: &Stack, ns: &str, body: &Value) -> u16 {
    let path = format!("/v2/namespaces/{ns}");
    s.call("POST", &path, Some(TENANT), Some(body)).await.status
}

/// Write to `ns` and wait for its record: the spool is one log, so every
/// record built before it has been published by then.
pub async fn barrier(s: &Stack, ns: &str) {
    assert_eq!(
        write(s, ns, &json!({"upsert_rows": [{"id": 1}]})).await,
        200
    );
    s.wait_records(TOPIC, &physical(ns), 1).await;
}

pub fn ids(records: &[Raw]) -> Vec<u64> {
    records
        .iter()
        .map(|r| {
            let v: Value = serde_json::from_str(&r.value).unwrap();
            v["upsert_rows"][0]["id"].as_u64().unwrap()
        })
        .collect()
}

/// Each record as `write <first row's id>`, or its route for the others.
pub fn labels(records: &[Raw]) -> Vec<String> {
    records
        .iter()
        .map(|r| match r.decode().meta.route {
            Route::Write => {
                let v: Value = serde_json::from_str(&r.value).unwrap();
                format!("write {}", v["upsert_rows"][0]["id"])
            }
            route => route.as_str().to_owned(),
        })
        .collect()
}

/// Send a write's mirror for `logical` straight to the bridge, as Envoy
/// would, with `request_id`; Envoy logs no outcome for it. Its status.
pub async fn orphan_mirror(s: &Stack, logical: &str, request_id: &str) -> u16 {
    let phys = physical(logical);
    let r = reqwest::Client::new()
        .post(format!(
            "{}/v2/namespaces/{phys}",
            s.bridge().url().await.unwrap()
        ))
        .header("x-request-id", request_id)
        .header("x-tpx-tenant", TENANT)
        .header("x-tpx-logical-ns", logical)
        .header("x-tpx-physical-ns", &phys)
        .header("x-tpx-cluster", "b")
        .header("x-tpx-route", "write")
        .header("content-type", "application/json")
        .body(r#"{"upsert_rows":[{"id":1}]}"#)
        .send()
        .await
        .unwrap();
    r.status().as_u16()
}

/// The file at `path` inside the bridge's container.
pub fn bridge_file(s: &Stack, path: &str) -> Vec<u8> {
    let addr = s.bridge().internal_addr();
    let container = addr.split(':').next().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("object");
    let cp = std::process::Command::new("docker")
        .args(["cp", &format!("{container}:{path}")])
        .arg(&out)
        .status()
        .unwrap();
    assert!(cp.success());
    std::fs::read(&out).unwrap()
}

/// A record as Kafka holds it, before decoding.
#[derive(Debug, Clone)]
pub struct Raw {
    pub key: String,
    pub headers: Vec<(String, String)>,
    pub value: String,
}

impl Raw {
    /// The record the bridge wrote.
    pub fn decode(&self) -> CaptureRecord {
        CaptureRecord::decode(
            self.key.as_bytes(),
            self.headers.iter().map(|(k, v)| (k.as_str(), v.as_bytes())),
            self.value.clone().into_bytes(),
        )
        .unwrap_or_else(|e| panic!("{e}: {self:?}"))
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

fn parse(v: &Value) -> Raw {
    let text = |v: &Value| v.as_str().unwrap_or_default().to_owned();
    Raw {
        key: text(&v["key"]),
        headers: v["headers"]
            .as_array()
            .map(|hs| {
                hs.iter()
                    .map(|h| (text(&h["key"]), text(&h["value"])))
                    .collect()
            })
            .unwrap_or_default(),
        value: text(&v["value"]),
    }
}

impl Stack {
    fn redpanda(&self) -> &tpx_testkit::Running {
        self.redpanda.as_ref().expect("a capture stack")
    }

    pub fn bridge(&self) -> &tpx_testkit::Running {
        self.bridge.as_ref().expect("a capture stack")
    }

    /// Every record on `topic` so far, oldest first; none if the topic does
    /// not exist yet.
    pub async fn records(&self, topic: &str) -> Vec<Raw> {
        let listed = self
            .redpanda()
            .exec(&["rpk", "topic", "list", "--format", "json"])
            .await
            .unwrap();
        if !listed.contains(&format!("\"{topic}\"")) {
            return Vec::new();
        }
        let out = self
            .redpanda()
            .exec(&[
                "rpk", "topic", "consume", topic, "--offset", ":end", "--format", "json",
            ])
            .await
            .unwrap();
        // `rpk` prints each record as an indented JSON object.
        serde_json::Deserializer::from_str(&out)
            .into_iter::<Value>()
            .map(|v| parse(&v.unwrap_or_else(|e| panic!("{e}: {out}"))))
            .collect()
    }

    /// The records on `topic` keyed `physical`, once there are at least `n`.
    pub async fn wait_records(&self, topic: &str, physical: &str, n: usize) -> Vec<Raw> {
        let mut seen = 0;
        for _ in 0..240 {
            let r: Vec<Raw> = self
                .records(topic)
                .await
                .into_iter()
                .filter(|r| r.key == physical)
                .collect();
            if r.len() >= n {
                return r;
            }
            seen = r.len();
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        let logs = self.bridge().logs().await.unwrap_or_default();
        let metrics = self.bridge_metrics().await;
        panic!(
            "{seen} of {n} records for {physical} on {topic}\n--- bridge ---\n{logs}\n{metrics}"
        );
    }

    /// The bridge's Prometheus text.
    pub async fn bridge_metrics(&self) -> String {
        let base = self.bridge().url_on(BRIDGE_ADMIN_PORT).await.unwrap();
        reqwest::get(format!("{base}/metrics"))
            .await
            .unwrap()
            .text()
            .await
            .unwrap()
    }

    /// One sample, `name{labels}` exactly as rendered, or 0.
    pub async fn bridge_metric(&self, series: &str) -> u64 {
        let text = self.bridge_metrics().await;
        text.lines()
            .find_map(|l| l.strip_prefix(series)?.strip_prefix(' ')?.parse().ok())
            .unwrap_or(0)
    }

    /// A metric summed over all its labels, or 0.
    pub async fn bridge_total(&self, name: &str) -> u64 {
        let text = self.bridge_metrics().await;
        text.lines()
            .filter(|l| !l.starts_with('#'))
            .filter_map(|l| {
                let (series, v) = l.rsplit_once(' ')?;
                let n = series.split('{').next()?;
                (n == name).then(|| v.parse::<u64>().ok()).flatten()
            })
            .sum()
    }

    /// Wait until the bridge's `series` reaches `want`.
    pub async fn wait_metric(&self, series: &str, want: u64) {
        let probe = || async {
            let got = self.bridge_metric(series).await;
            if got == want {
                Ok(())
            } else {
                Err(format!("{series} is {got}, not {want}"))
            }
        };
        if let Err(e) = wait_until(probe, Duration::from_mins(1), Duration::from_millis(100)).await
        {
            let logs = self.bridge().logs().await.unwrap_or_default();
            panic!("{e}\n--- bridge ---\n{logs}");
        }
    }
}

/// Secrets the scan looks for: the upstream key, the client token, and the
/// `source_api_key` the AC3 copy sends.
pub const SOURCE_KEY: &str = "stolen-source-key-5d1e";
pub const SECRETS: [&str; 3] = [UPSTREAM_KEY, CLIENT_TOKEN, SOURCE_KEY];

/// Whether any record carries a secret in its key, a header name or value,
/// or its value, or has an `authorization` header at all. Names the record,
/// never the secret.
pub fn scan(records: &[Raw]) -> Result<(), String> {
    for (i, r) in records.iter().enumerate() {
        let mut text = format!("{}\n{}\n", r.key, r.value);
        for (k, v) in &r.headers {
            let _ = writeln!(text, "{k}: {v}");
        }
        assert_absent(&format!("record {i} ({})", r.key), &text, &SECRETS)?;
        if r.headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("authorization"))
        {
            return Err(format!(
                "record {i} ({}) has an authorization header",
                r.key
            ));
        }
    }
    Ok(())
}
