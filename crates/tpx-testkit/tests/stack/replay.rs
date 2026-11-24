//! Helpers for the `replay` Docker tier (P10): the capture stack of P09,
//! plus the replay image run as a one-shot job on the same network. The
//! job reaches Redpanda and Envoy by their network names and reads the
//! bridge's claim-checked objects through the shared volume.

use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::SemaphorePermit;
use tpx_testkit::services::replay;
use tpx_testkit::{Running, create};

use super::capture::{TOPIC, capturing_with};
use super::{CLIENT_TOKEN, Stack};

/// The source tenant: its writes go to the mock (region `b`) with its key.
pub const SOURCE: &str = "region-b-acme";
/// The target tenant: another key and context, same region.
pub const TARGET: &str = "region-b-globex";
/// Where the job's client token is copied, and what it holds.
pub const TOKEN_FILE: &str = "/etc/tpx/token";
/// The report the jobs write.
/// Where the backfill test saves the `offsets` output.
pub const OFFSETS_FILE: &str = "/etc/tpx/offsets.json";
pub const REPORT: &str = "/etc/tpx/report.jsonl";

/// A capture stack whose bridge claim-checks bodies over 4 KiB, so a
/// claim check is cheap to make.
pub async fn replaying(test: &str) -> (Stack, SemaphorePermit<'static>) {
    capturing_with(
        test,
        json!({"join_timeout_ms": 2000, "inline_cap_bytes": 4096}),
    )
    .await
}

/// The physical namespace of `tenant`'s `ns`.
pub fn physical_of(tenant: &str, ns: &str) -> String {
    format!("t_{tenant}__{ns}")
}

/// A job replaying `namespaces` of `source` as `target`, with `extra`
/// fields on top.
pub fn job(
    s: &Stack,
    name: &str,
    source: &str,
    target: &str,
    namespaces: &Value,
    extra: &Value,
) -> Value {
    let mut v = json!({
        "job": name,
        "brokers": s.redpanda.as_ref().expect("a capture stack").internal_addr(),
        "topic": TOPIC,
        "proxy": format!("http://{}", s.envoy.internal_addr()),
        "source": {"tenant": source, "namespaces": namespaces},
        "target": {
            "headers": {"x-tenant": target},
            "secret_headers": {"authorization": TOKEN_FILE}
        },
        "report": REPORT,
    });
    for (k, x) in extra.as_object().expect("an object") {
        v[k] = x.clone();
    }
    v
}

/// The job's container, created and not started, named after the job so
/// several can exist on one stack.
pub async fn replayer(s: &Stack, config: &Value) -> Running {
    replayer_with(s, config, &[]).await
}

/// [`replayer`] with more files in the container, as (path, contents).
pub async fn replayer_with(s: &Stack, config: &Value, files: &[(&str, String)]) -> Running {
    let mut svc = replay(&config.to_string())
        .with_file(TOKEN_FILE, format!("Bearer {CLIENT_TOKEN}\n").as_bytes());
    for (path, text) in files {
        svc = svc.with_file(path, text.as_bytes());
    }
    svc.alias = format!("replay-{}", config["job"].as_str().expect("a job name"));
    create(svc, &s.net).await.unwrap()
}

/// The same image running `offsets` for `config`: the end offsets.
pub async fn end_offsets(s: &Stack, config: &Value) -> Value {
    let mut svc = replay(&config.to_string())
        .with_file(TOKEN_FILE, format!("Bearer {CLIENT_TOKEN}\n").as_bytes());
    svc.alias = "offsets".into();
    svc.cmd.insert(0, "offsets".into());
    let r = create(svc, &s.net).await.unwrap();
    let (code, logs) = r.run_once(Duration::from_mins(1)).await.unwrap();
    assert_eq!(code, 0, "{logs}");
    let line = logs
        .lines()
        .find(|l| l.starts_with("{\"offsets\""))
        .unwrap_or_else(|| panic!("no offsets in {logs}"));
    serde_json::from_str(line).unwrap()
}

/// Run the job to its exit: its status and logs.
pub async fn run(r: &Running) -> (i32, String) {
    r.run_once(Duration::from_mins(3)).await.unwrap()
}

/// Every line of the job's report so far.
pub async fn report(r: &Running) -> Vec<Value> {
    let text = String::from_utf8(r.read_file(REPORT).await.unwrap()).unwrap();
    text.lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

/// The summary lines of the report, one per run.
pub fn summaries(lines: &[Value]) -> Vec<Value> {
    lines
        .iter()
        .filter_map(|l| l.get("summary").cloned())
        .collect()
}

/// Upsert row `id` with value `v` into `tenant`'s `ns` through the proxy.
pub async fn upsert(s: &Stack, tenant: &str, ns: &str, id: u64, v: &str) {
    let body = json!({"upsert_rows": [{"id": id, "v": v}]});
    let r = s
        .call(
            "POST",
            &format!("/v2/namespaces/{ns}"),
            Some(tenant),
            Some(&body),
        )
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
}

/// Every row of `tenant`'s `ns`, through the proxy, by id.
pub async fn rows(s: &Stack, tenant: &str, ns: &str) -> Vec<Value> {
    let q = json!({"rank_by": ["id", "asc"], "top_k": 10_000, "include_attributes": ["v"]});
    let r = s
        .call(
            "POST",
            &format!("/v2/namespaces/{ns}/query"),
            Some(tenant),
            Some(&q),
        )
        .await;
    assert_eq!(r.status, 200, "{:?}", r.body);
    r.body["rows"].as_array().cloned().unwrap_or_default()
}

/// The write bodies the mock received for a physical namespace, in order.
pub async fn writes_to(s: &Stack, physical: &str) -> Vec<Value> {
    let path = format!("/v2/namespaces/{physical}");
    s.recorded()
        .await
        .into_iter()
        .filter(|r| r["method"] == "POST" && r["path"] == path.as_str())
        .collect()
}
