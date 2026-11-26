//! The guide's access log, on (P18, M13 of the review).

use serde_json::{Value, json};
use tpx_testkit::assert_absent;

use crate::stack::{self, CLIENT_TOKEN, UPSTREAM_KEY};

/// P18-AC6: with the guide's access log on, each request is one line with
/// its tenant, route and status, the brain's own reply told apart by its
/// details, no credential, and no decision header the client forged.
#[tokio::test]
#[ignore = "docker: cargo xtask e2e read"]
async fn p18_ac6_the_access_log_names_the_decision_and_no_credential() {
    let tune = stack::Tuning {
        access_log: true,
        // Envoy flushes access logs every 10 s by default.
        envoy_args: vec!["--file-flush-interval-msec".into(), "100".into()],
        ..stack::Tuning::default()
    };
    let s = stack::up_configured(
        stack::Backend::from_env(),
        "p18log",
        false,
        false,
        None,
        &tune,
    )
    .await;
    let query = json!({"rank_by": ["id", "asc"], "top_k": 1});
    let path = "/v2/namespaces/orders/query";
    s.call("POST", path, Some("region-b-acme"), Some(&query))
        .await;
    // A refused request that forges the brain's decision headers: the
    // guide's early mutation drops them, so its line names no tenant.
    let forged = [
        ("x-tpx-tenant", "forged-tenant"),
        ("x-tpx-cluster", "forged"),
    ];
    let r = s
        .send_raw(
            &s.proxy,
            "/v2/namespaces/o/query",
            Some("refuse-x"),
            &forged,
            b"{}".to_vec(),
        )
        .await;
    assert_eq!(r.status, 403);
    let (logs, lines) = access_lines(&s).await;
    let routed = lines
        .iter()
        .find(|v| v["tenant"] == "region-b-acme")
        .unwrap_or_else(|| panic!("no routed line in {logs}"));
    assert_eq!(routed["region"], "b");
    assert_eq!(routed["namespace"], "orders");
    assert!(
        lines
            .iter()
            .any(|v| v["status"] == 403 && v["details"] == "tpx_local_reply"),
        "{logs}"
    );
    assert_absent("envoy log", &logs, &[CLIENT_TOKEN, UPSTREAM_KEY]).unwrap();
    assert!(
        !logs.contains("forged"),
        "a client's x-tpx-* header reached the log: {logs}"
    );
}

/// Envoy's log and its access log lines, once both requests' lines are in.
async fn access_lines(s: &stack::Stack) -> (String, Vec<Value>) {
    let (mut logs, mut lines) = (String::new(), Vec::new());
    for _ in 0..50 {
        logs = s.brain_logs().await;
        lines = logs
            .lines()
            .filter_map(|l| serde_json::from_str::<Value>(l.trim()).ok())
            .filter(|v| v.get("details").is_some())
            .collect::<Vec<Value>>();
        if lines.len() >= 2 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    (logs, lines)
}
