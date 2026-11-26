//! The binary end to end, in tier 1: librdkafka's in-process mock cluster
//! as the topic, a loopback HTTP server as the proxy.

// Helpers outside test bodies may unwrap too: a failure is a failed test.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use rdkafka::ClientConfig;
use rdkafka::message::{Header, OwnedHeaders};
use rdkafka::mocking::MockCluster;
use rdkafka::producer::{BaseProducer, BaseRecord, Producer as _};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;
use tpx_core::capture::{CaptureRecord, RecordMeta};
use tpx_core::{LogicalNamespace, PhysicalNamespace, Region, Route, TenantId};

const TOPIC: &str = "tpx.mutations";
const TOKEN: &str = "Bearer client-token-91c2";

fn bin(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_tpx-replay"))
        .args(args)
        .output()
        .unwrap()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

#[test]
fn usage_and_config_errors_exit_2() {
    for args in [
        &[][..],
        &["--config"],
        &["offsets"],
        &["run", "--config", "x"],
    ] {
        let o = bin(args);
        assert_eq!(o.status.code(), Some(2), "{args:?}");
        assert!(stderr(&o).contains("usage"), "{}", stderr(&o));
    }
    let o = bin(&["--config", "/no/such/file.json"]);
    assert_eq!(o.status.code(), Some(2));
    assert!(stderr(&o).contains("/no/such/file.json"), "{}", stderr(&o));
    let dir = tempfile::tempdir().unwrap();
    let bad = dir.path().join("bad.json");
    std::fs::write(&bad, r#"{"job":"x"}"#).unwrap();
    let o = bin(&["--config", bad.to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(2));
    assert!(stderr(&o).contains("config"), "{}", stderr(&o));
}

fn record(id: u64) -> CaptureRecord {
    let ns = |s| LogicalNamespace::parse(s).unwrap();
    CaptureRecord {
        meta: RecordMeta {
            request_id: format!("rid-{id}"),
            record_id: None,
            tenant: TenantId::parse("acme").unwrap(),
            logical: ns("orders"),
            physical: PhysicalNamespace::parse("t_acme__orders").unwrap(),
            region: Region::parse("b").unwrap(),
            route: Route::Write,
            method: "POST".into(),
            captured_at: UNIX_EPOCH + Duration::from_hours(490_000),
            status: Some(200),
            content_type: Some("application/json".into()),
            claim_check: None,
            dead_letter: None,
        },
        value: format!(r#"{{"encryption":{{"mode":"customer-managed","key_name":"k1"}},"upsert_rows":[{{"id":{id}}}]}}"#)
            .into_bytes(),
    }
}

fn produce(brokers: &str, ids: std::ops::Range<u64>) {
    let p: BaseProducer = ClientConfig::new()
        .set("bootstrap.servers", brokers)
        .create()
        .unwrap();
    for id in ids {
        let r = record(id);
        let mut h = OwnedHeaders::new();
        for (k, v) in r.headers() {
            h = h.insert(Header {
                key: k,
                value: Some(v.as_bytes()),
            });
        }
        p.send(
            BaseRecord::to(TOPIC)
                .key(r.key())
                .payload(&r.value)
                .headers(h),
        )
        .unwrap();
    }
    p.flush(Duration::from_secs(10)).unwrap();
}

type Seen = Arc<Mutex<Vec<(String, String)>>>;

/// A loopback HTTP/1.1 server answering every request with `status`.
async fn proxy(status: u16) -> (String, Seen) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap().to_string();
    let seen: Seen = Arc::default();
    let log = Arc::clone(&seen);
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            let log = Arc::clone(&log);
            tokio::spawn(async move {
                let mut buf = Vec::new();
                loop {
                    let end = loop {
                        if let Some(e) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                            break e;
                        }
                        let mut c = [0u8; 4096];
                        match s.read(&mut c).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buf.extend_from_slice(&c[..n]),
                        }
                    };
                    let head = String::from_utf8_lossy(&buf[..end]).to_ascii_lowercase();
                    let len: usize = head
                        .lines()
                        .find_map(|l| l.strip_prefix("content-length:"))
                        .map_or(0, |v| v.trim().parse().unwrap());
                    while buf.len() < end + 4 + len {
                        let mut c = [0u8; 4096];
                        let n = s.read(&mut c).await.unwrap();
                        buf.extend_from_slice(&c[..n]);
                    }
                    let body = String::from_utf8_lossy(&buf[end + 4..end + 4 + len]).into_owned();
                    buf.drain(..end + 4 + len);
                    log.lock().unwrap().push((head, body));
                    let reply = r#"{"status":"error","error":"no"}"#;
                    let a = format!(
                        "HTTP/1.1 {status} X\r\ncontent-length: {}\r\n\r\n{reply}",
                        reply.len()
                    );
                    if s.write_all(a.as_bytes()).await.is_err() {
                        return;
                    }
                }
            });
        }
    });
    (addr, seen)
}

fn config(dir: &Path, brokers: &str, proxy: &str) -> String {
    let token = dir.join("token");
    std::fs::write(&token, format!("{TOKEN}\n")).unwrap();
    let job = json!({
        "job": "cli",
        "brokers": brokers,
        "proxy": format!("http://{proxy}"),
        "source": {"tenant": "acme", "namespaces": {"orders": "orders_copy"}},
        "target": {"headers": {"x-tenant": "globex"}, "secret_headers": {"authorization": token}},
        "retry": {"initial_ms": 1, "max_ms": 1, "max_attempts": 1},
        "report": dir.join("report.jsonl"),
    });
    let path = dir.join("job.json");
    std::fs::write(&path, job.to_string()).unwrap();
    path.to_str().unwrap().to_owned()
}

fn report(dir: &Path) -> Vec<Value> {
    std::fs::read_to_string(dir.join("report.jsonl"))
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

async fn run_bin(args: Vec<String>) -> Output {
    tokio::task::spawn_blocking(move || {
        let a: Vec<&str> = args.iter().map(String::as_str).collect();
        bin(&a)
    })
    .await
    .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_job_replays_the_topic_through_the_proxy_and_resumes() {
    let cluster = MockCluster::new(1).unwrap();
    cluster.create_topic(TOPIC, 1, 1).unwrap();
    let brokers = cluster.bootstrap_servers();
    produce(&brokers, 0..3);
    let (addr, seen) = proxy(200).await;
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(dir.path(), &brokers, &addr);

    let o = run_bin(vec!["offsets".into(), "--config".into(), cfg.clone()]).await;
    assert_eq!(o.status.code(), Some(0), "{}", stderr(&o));
    let offsets: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(offsets, json!({"offsets": {"0": 3}}));

    let o = run_bin(vec!["--config".into(), cfg.clone()]).await;
    assert_eq!(o.status.code(), Some(0), "{}", stderr(&o));
    let lines = report(dir.path());
    assert_eq!(lines.len(), 4, "{lines:?}");
    assert_eq!(lines[3]["summary"]["applied"], 3);
    assert_eq!(lines[3]["summary"]["stopped"], "end");
    {
        let s = seen.lock().unwrap();
        assert_eq!(s.len(), 3);
        let (head, body) = &s[0];
        assert!(
            head.starts_with("post /v2/namespaces/orders_copy "),
            "{head}"
        );
        assert!(
            head.contains("x-tenant: globex") && head.contains(&TOKEN.to_ascii_lowercase()),
            "{head}"
        );
        assert_eq!(body, r#"{"upsert_rows":[{"id":0}]}"#, "encryption removed");
    }
    // P10-AC6's static half: what the binary prints carries no secret.
    assert!(!stderr(&o).contains("client-token"), "{}", stderr(&o));
    assert!(
        !std::fs::read_to_string(dir.path().join("report.jsonl"))
            .unwrap()
            .contains("client-token")
    );

    produce(&brokers, 3..5);
    let o = run_bin(vec!["--config".into(), cfg]).await;
    assert_eq!(o.status.code(), Some(0), "{}", stderr(&o));
    let ids: Vec<String> = seen
        .lock()
        .unwrap()
        .iter()
        .map(|(_, b)| b.clone())
        .collect();
    assert_eq!(ids.len(), 5, "only the two new records: {ids:?}");
    assert!(ids[3].contains("\"id\":3") && ids[4].contains("\"id\":4"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rejected_record_stops_the_job_with_status_1() {
    let cluster = MockCluster::new(1).unwrap();
    cluster.create_topic(TOPIC, 1, 1).unwrap();
    let brokers = cluster.bootstrap_servers();
    produce(&brokers, 0..2);
    let (addr, seen) = proxy(400).await;
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(dir.path(), &brokers, &addr);
    let o = run_bin(vec!["--config".into(), cfg]).await;
    assert_eq!(o.status.code(), Some(1), "{}", stderr(&o));
    let lines = report(dir.path());
    assert_eq!(lines[0]["reason"], "rejected");
    assert_eq!(lines[0]["error"], "no");
    assert_eq!(lines.last().unwrap()["summary"]["stopped"], "failure");
    assert_eq!(seen.lock().unwrap().len(), 1, "nothing after the failure");
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unwritable_report_path_is_a_setup_error() {
    let cluster = MockCluster::new(1).unwrap();
    cluster.create_topic(TOPIC, 1, 1).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let cfg = config(dir.path(), &cluster.bootstrap_servers(), "127.0.0.1:9");
    let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&cfg).unwrap()).unwrap();
    v["report"] = json!(dir.path().join("no/such/dir/r.jsonl"));
    std::fs::write(&cfg, v.to_string()).unwrap();
    let o = run_bin(vec!["--config".into(), cfg]).await;
    assert_eq!(o.status.code(), Some(2), "{}", stderr(&o));
    assert!(stderr(&o).contains("report"), "{}", stderr(&o));
}

/// P18-AC8: `--help` prints the usage and exits 0, before reading any
/// config or binding anything.
#[test]
fn p18_ac8_help_prints_usage_and_exits_0() {
    for flag in ["--help", "-h"] {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_tpx-replay"))
            .arg(flag)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(0), "{flag}");
        let stdout = String::from_utf8(out.stdout).unwrap();
        assert!(stdout.contains("usage: tpx-replay"), "{stdout}");
    }
}
