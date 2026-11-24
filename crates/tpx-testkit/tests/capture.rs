//! The `capture` Docker tier. P02 ships the Redpanda helper and proves it
//! starts; P09 adds the capture tests. Run by `cargo xtask e2e capture`.

use tpx_testkit::containers::start;
use tpx_testkit::network_name;
use tpx_testkit::services::redpanda;

#[tokio::test]
#[ignore = "docker: cargo xtask e2e capture"]
async fn redpanda_starts_and_reports_ready() {
    let net = network_name("redpanda");
    let r = start(redpanda(), &net).await.unwrap();
    assert!(
        r.internal_addr().ends_with("-redpanda:9092"),
        "{}",
        r.internal_addr()
    );
    let logs = r.logs().await.unwrap();
    assert!(!logs.is_empty());
}
