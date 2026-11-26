//! The pipeline under load (P16): backpressure from the spool, and
//! records decided on their own.
//!
//! These run in real time: they wait for acks, and with Tokio's clock
//! paused an idle runtime jumps to the ack timeout while a spool fsync is
//! still running on a blocking thread, which fails the ack.

use super::*;

/// P16-AC1: a spool that is nearly full refuses new capture streams at
/// their headers, before the filter forwards the write; once Kafka
/// drains it, streams are taken again.
#[tokio::test]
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
        r.metric("tpx_bridge_refused_total", &[("reason", "spool_full")]),
        1
    );
    assert_eq!(
        r.metric("tpx_bridge_dropped_total", &[("reason", "spool_full")]),
        0,
        "a refusal is not a lost record"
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

/// P16-AC2: a retry whose first attempt broke off, and two concurrent
/// streams that share a request id, are each published and acked: the
/// outcome and the ack go to the stream that carried them, and each record
/// has its own record id, so a consumer that deduplicates keeps them all.
#[tokio::test]
async fn p16_ac2_streams_sharing_a_request_id_are_each_published() {
    let r = rig();
    let first = r.later("dup", "orders", b"{\"try\":1}").await;
    break_off(first).await;
    let retry = r
        .open(stream("dup", "orders", b"{\"try\":2}", Some(200)))
        .await;
    let acked = retry.collect().await.unwrap().trailers().cloned();
    assert_eq!(acked.unwrap()[ACK], "spooled");
    let a = r.later("twin", "other", b"{}").await;
    let b = r.later("twin", "other", b"{}").await;
    finish(b, 200).await;
    finish(a, 201).await;
    r.until("three records", |r| r.ids(Topic::Mutations).len() == 3)
        .await;
    assert_eq!(r.ids(Topic::Mutations), ["dup", "twin", "twin"]);
    let keys: std::collections::HashSet<String> = r
        .kafka
        .records(Topic::Mutations)
        .iter()
        .map(|rec| rec.meta.dedupe_key().to_owned())
        .collect();
    assert_eq!(keys.len(), 3, "a consumer keeps all three: {keys:?}");
    assert!(
        r.ids(Topic::DeadLetter).is_empty(),
        "no duplicate dead letter"
    );
}

/// P16-AC3: a write is spooled and acked while an earlier write to its
/// namespace is still streaming its body; writes that follow one another
/// keep their order.
#[tokio::test]
async fn p16_ac3_a_write_is_acked_while_an_earlier_one_still_streams() {
    let r = rig();
    let slow = r.later("slow", "orders", b"{\"big\":").await;
    let quick = r.open(stream("quick", "orders", b"{}", Some(200))).await;
    let acked = tokio::time::timeout(Duration::from_secs(1), quick.collect())
        .await
        .expect("the quick write waited for the slow one");
    assert_eq!(acked.unwrap().trailers().unwrap()[ACK], "spooled");
    for id in ["s1", "s2", "s3"] {
        let w = r.open(stream(id, "orders", b"{}", Some(200))).await;
        w.collect().await.unwrap();
    }
    finish(slow, 200).await;
    r.until("five records", |r| r.ids(Topic::Mutations).len() == 5)
        .await;
    assert_eq!(r.ids(Topic::Mutations), ["quick", "s1", "s2", "s3", "slow"]);
}

/// A 2xx whose record can never be (its body over `max_body_bytes`, or
/// over what the join may hold) is a gap, and its ack fails at once
/// rather than at the ack timeout.
#[tokio::test]
async fn a_2xx_that_will_have_no_record_is_a_gap_and_fails_at_once() {
    for (max_body_bytes, max_pending_bytes, reason) in
        [(80, 1 << 20, "body_too_large"), (1 << 20, 8, "overflow")]
    {
        let dir = tempfile::tempdir().unwrap();
        let c = Config {
            max_body_bytes,
            max_pending_bytes,
            ..config(dir.path())
        };
        let r = rig_config(dir, InMemoryProducer::new(), &c);
        let body: &'static [u8] = if reason == "overflow" {
            b"{\"upsert_rows\":[]}"
        } else {
            &[b' '; 100]
        };
        let answer = r.open(stream("lost", "orders", body, Some(200))).await;
        let collected = tokio::time::timeout(Duration::from_secs(2), answer.collect())
            .await
            .expect("answered before the ack timeout")
            .unwrap();
        assert_eq!(collected.trailers().unwrap()[ACK], "failed", "{reason}");
        r.until("counted", |r| {
            r.metric("tpx_bridge_dropped_total", &[("reason", reason)]) == 1
        })
        .await;
        assert_eq!(
            r.metric("tpx_bridge_gap_total", &[("route", "write")]),
            1,
            "{reason}"
        );
        assert!(r.ids(Topic::Mutations).is_empty());
    }
}
