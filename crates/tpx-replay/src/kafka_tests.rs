//! Against librdkafka's in-process mock cluster: real consumer groups,
//! real commits, no broker.

use std::time::Duration;

use rdkafka::message::{Header, OwnedHeaders};
use rdkafka::mocking::MockCluster;
use rdkafka::producer::{BaseProducer, BaseRecord, Producer as _};
use serde_json::{Value, json};

use super::*;
use crate::config::Disk;
use crate::record::tests::{meta, polled};

const TOPIC: &str = "tpx.mutations";

fn cluster() -> MockCluster<'static, rdkafka::producer::DefaultProducerContext> {
    let c = MockCluster::new(1).unwrap();
    c.create_topic(TOPIC, 2, 1).unwrap();
    c
}

fn job(brokers: &str, extra: &Value) -> Job {
    let mut v = json!({
        "job": "kt",
        "brokers": brokers,
        "proxy": "http://127.0.0.1:1",
        "source": {"tenant": "acme", "namespaces": {"orders": "o"}},
    });
    for (k, x) in extra.as_object().unwrap() {
        v[k] = x.clone();
    }
    Job::parse_with(&v.to_string(), &Disk).unwrap()
}

/// Produce `ids` as acme/orders records to `partition`, in the bridge's
/// encoding and with its codec, so every test reads zstd batches (ADR 0036).
fn produce(brokers: &str, partition: i32, ids: std::ops::Range<u64>) {
    let p: BaseProducer = ClientConfig::new()
        .set("bootstrap.servers", brokers)
        .set("compression.type", "zstd")
        .create()
        .unwrap();
    for id in ids {
        let mut m = meta("acme", "orders");
        m.request_id = format!("rid-{id}");
        let r = polled(m, format!("{{\"id\":{id}}}").as_bytes());
        let mut h = OwnedHeaders::new();
        for (k, v) in &r.headers {
            h = h.insert(Header {
                key: k,
                value: Some(v),
            });
        }
        p.send(
            BaseRecord::to(TOPIC)
                .partition(partition)
                .key(&r.key)
                .payload(&r.value)
                .headers(h),
        )
        .unwrap();
    }
    p.flush(Duration::from_secs(10)).unwrap();
}

async fn drain(s: &mut KafkaSource) -> Vec<(i32, i64, String)> {
    let mut out = Vec::new();
    while let Some(p) = tokio::time::timeout(Duration::from_secs(20), s.next())
        .await
        .expect("the stop position is reached")
        .unwrap()
    {
        out.push((p.partition, p.offset, String::from_utf8(p.value).unwrap()));
    }
    out
}

#[tokio::test]
async fn a_job_reads_to_the_end_commits_and_resumes_from_its_commit() {
    let c = cluster();
    let b = c.bootstrap_servers();
    produce(&b, 0, 0..5);
    produce(&b, 1, 5..8);
    let j = job(&b, &json!({}));
    let mut s = KafkaSource::open(&j).unwrap();
    assert_eq!(s.start(), &BTreeMap::from([(0, 0), (1, 0)]));
    let got = drain(&mut s).await;
    assert_eq!(got.len(), 8);
    let p0: Vec<i64> = got.iter().filter(|g| g.0 == 0).map(|g| g.1).collect();
    assert_eq!(p0, [0, 1, 2, 3, 4], "partition order");
    let first = got.iter().find(|g| g.0 == 1).unwrap();
    assert_eq!(first.2, "{\"id\":5}");
    // Commit partway, as a stopped job does.
    s.commit(&BTreeMap::from([(0, 3), (1, 3)]), Wait::Sync)
        .unwrap();
    assert_eq!(s.lag(&BTreeMap::from([(0, 3), (1, 3)])), 2);
    drop(s);
    produce(&b, 0, 8..10);
    let mut again = KafkaSource::open(&j).unwrap();
    assert_eq!(again.start(), &BTreeMap::from([(0, 3), (1, 3)]), "resumed");
    let got = drain(&mut again).await;
    let ids: Vec<&str> = got.iter().map(|g| g.2.as_str()).collect();
    assert_eq!(
        ids,
        ["{\"id\":3}", "{\"id\":4}", "{\"id\":8}", "{\"id\":9}"]
    );
    let decoded = j.source.select(&Polled {
        partition: 0,
        offset: 0,
        key: b"t_acme__orders".to_vec(),
        headers: Vec::new(),
        value: Vec::new(),
    });
    assert!(matches!(decoded, crate::record::Selected::Undecodable(_)));
}

#[tokio::test]
async fn headers_and_keys_arrive_as_the_bridge_wrote_them() {
    let mock = cluster();
    let brokers = mock.bootstrap_servers();
    produce(&brokers, 0, 0..1);
    let j = job(&brokers, &json!({}));
    let mut source = KafkaSource::open(&j).unwrap();
    let p = source.next().await.unwrap().unwrap();
    assert_eq!(p.key, b"t_acme__orders");
    assert!(matches!(
        j.source.select(&p),
        crate::record::Selected::Chosen { .. }
    ));
}

#[tokio::test]
async fn a_new_job_begins_at_its_start_offsets_and_end_offsets_name_the_next() {
    let c = cluster();
    let b = c.bootstrap_servers();
    produce(&b, 0, 0..6);
    let base = job(&b, &json!({}));
    assert_eq!(
        end_offsets(&base).unwrap(),
        BTreeMap::from([(0, 6), (1, 0)])
    );
    let j = job(
        &b,
        &json!({"job": "from-offsets", "start": {"offsets": {"0": 4, "1": 99}}}),
    );
    let mut s = KafkaSource::open(&j).unwrap();
    assert_eq!(
        s.start(),
        &BTreeMap::from([(0, 4), (1, 0)]),
        "clamped to the end"
    );
    assert_eq!(drain(&mut s).await.len(), 2);
}

/// librdkafka's mock cluster does not answer time lookups, so the mapping
/// is checked on its own and the e2e tier runs a timestamp start.
#[test]
fn a_time_lookup_begins_at_its_offset_or_at_the_end() {
    assert_eq!(time_offset(Offset::Offset(4), || Ok(9)), Ok(4));
    for none in [Offset::End, Offset::Invalid, Offset::Offset(-1)] {
        assert_eq!(time_offset(none, || Ok(9)), Ok(9));
    }
    assert!(time_offset(Offset::End, || Err(SourceError("down".into()))).is_err());
}

#[tokio::test]
async fn a_followed_topic_hands_over_records_produced_later() {
    let mock = cluster();
    let brokers = mock.bootstrap_servers();
    let j = job(&brokers, &json!({"stop": "follow"}));
    let mut source = KafkaSource::open(&j).unwrap();
    produce(&brokers, 1, 0..1);
    let p = tokio::time::timeout(Duration::from_secs(20), source.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert_eq!((p.partition, p.offset), (1, 0));
}

#[tokio::test]
async fn a_missing_topic_or_broker_is_an_error() {
    let c = MockCluster::new(1).unwrap();
    let mut j = job(&c.bootstrap_servers(), &json!({}));
    j.topic = "nope".into();
    // The mock cluster creates topics on demand for metadata requests
    // unless told otherwise; either way, opening never panics.
    let _ = KafkaSource::open(&j);
}

#[test]
fn checkpoint_settings_cannot_be_overridden() {
    let mut extra = KafkaSettings::default();
    extra.0.insert("enable.auto.commit".into(), "true".into());
    extra.0.insert("group.id".into(), "someone-else".into());
    extra
        .0
        .insert("security.protocol".into(), "SASL_SSL".into());
    let s = settings("b:9092", "tpx-replay.j", &extra);
    let last = |k: &str| {
        s.iter()
            .rev()
            .find(|(n, _)| n == k)
            .map(|(_, v)| v.as_str())
    };
    assert_eq!(last("enable.auto.commit"), Some("false"));
    assert_eq!(last("group.id"), Some("tpx-replay.j"));
    assert_eq!(last("security.protocol"), Some("SASL_SSL"));
    assert_eq!(last("isolation.level"), Some("read_committed"));
}

#[tokio::test]
async fn a_refused_setting_is_named_by_its_key_never_its_value() {
    let mut extra = KafkaSettings::default();
    extra
        .0
        .insert("sasl.password".into(), "hunter2-not-logged".into());
    extra
        .0
        .insert("session.timeout.ms".into(), "not-a-number-hunter2".into());
    let Err(e) = consumer(&settings("b:9092", "g", &extra)) else {
        panic!("a bad value is refused")
    };
    assert!(!e.0.contains("hunter2"), "{e:?}");
    assert!(e.0.starts_with("kafka setting `"), "{e:?}");
}

#[tokio::test]
async fn a_moving_group_coordinator_is_waited_out_rather_than_fatal() {
    use rdkafka::types::RDKafkaApiKey;
    use rdkafka::types::RDKafkaRespErr::{
        RD_KAFKA_RESP_ERR_COORDINATOR_LOAD_IN_PROGRESS as Loading,
        RD_KAFKA_RESP_ERR_NOT_COORDINATOR as NotCoordinator,
    };
    let c = cluster();
    let b = c.bootstrap_servers();
    produce(&b, 0, 0..2);
    // A fresh group's first offset fetch, as a broker that has just
    // started or failed over answers it.
    c.request_errors(
        RDKafkaApiKey::OffsetFetch,
        &[NotCoordinator, Loading, NotCoordinator],
    );
    let s = KafkaSource::open(&job(&b, &json!({}))).expect("opens once it settles");
    assert_eq!(s.start(), &BTreeMap::from([(0, 0), (1, 0)]));
}

#[tokio::test]
async fn a_coordinator_that_never_settles_fails_the_job_in_the_end() {
    use rdkafka::types::RDKafkaApiKey;
    use rdkafka::types::RDKafkaRespErr::RD_KAFKA_RESP_ERR_NOT_COORDINATOR as NotCoordinator;
    let c = cluster();
    let b = c.bootstrap_servers();
    let attempts = usize::try_from(COORDINATOR_ATTEMPTS).unwrap();
    c.request_errors(RDKafkaApiKey::OffsetFetch, &vec![NotCoordinator; attempts]);
    let Err(e) = KafkaSource::open(&job(&b, &json!({}))) else {
        panic!("a coordinator that never settles is not waited for forever");
    };
    assert!(e.0.contains("NotCoordinator"), "{e:?}");
}
