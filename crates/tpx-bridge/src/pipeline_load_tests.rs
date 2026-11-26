//! The pipeline under load (P16): backpressure from the spool, and
//! records decided on their own.

use super::*;

/// P16-AC1: a spool that is nearly full refuses new capture streams at
/// their headers, before the filter forwards the write; once Kafka
/// drains it, streams are taken again.
#[tokio::test(start_paused = true)]
async fn p16_ac1_a_nearly_full_spool_refuses_streams_until_kafka_drains_it() {
    let dir = tempfile::tempdir().unwrap();
    let kafka = InMemoryProducer::new();
    kafka.hold();
    let c = Config {
        // One segment per record, so an acknowledged one is deleted.
        spool_segment_bytes: 1,
        spool_max_bytes: 4_096,
        ..config(dir.path())
    };
    let r = rig_config(dir, kafka.clone(), &c);
    let mut taken = 0;
    let refused = loop {
        assert!(taken < 100, "the spool never filled");
        let resp = r
            .bridge
            .mirrors
            .handle(stream(&format!("w{taken}"), "orders", b"{}", Some(200)))
            .await;
        if resp.status() != 200 {
            break resp.status();
        }
        let acked = resp
            .into_body()
            .collect()
            .await
            .unwrap()
            .trailers()
            .cloned();
        assert_eq!(
            acked.unwrap()[ACK],
            "spooled",
            "every taken write is spooled"
        );
        taken += 1;
    };
    assert_eq!(refused, 503);
    assert!(taken > 0);
    assert_eq!(
        r.metric("tpx_bridge_dropped_total", &[("reason", "spool_full")]),
        1
    );
    assert_eq!(
        r.metric("tpx_bridge_gap_total", &[("route", "write")]),
        0,
        "nothing admitted was lost"
    );
    kafka.release();
    r.until("all published", |r| r.ids(Topic::Mutations).len() == taken)
        .await;
    r.until("room again", |r| r.bridge.shared.room.has_room())
        .await;
    let again = r.open(stream("after", "orders", b"{}", Some(200))).await;
    let acked = again.collect().await.unwrap().trailers().cloned();
    assert_eq!(acked.unwrap()[ACK], "spooled");
}
