//! The guide's access log, on (P18, M13 of the review).

use serde_json::{Value, json};
use tpx_testkit::assert_absent;

use crate::stack::{self, CLIENT_TOKEN, UPSTREAM_KEY};

/// P18-AC6: with the guide's access log on, each request is one line with
/// its tenant, route and status, the brain's own reply told apart by its
/// details, and no credential.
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
    let r = s
        .call("GET", "/v1/namespaces/o/metadata", Some("refuse-x"), None)
        .await;
    assert_eq!(r.status, 403);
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
}
