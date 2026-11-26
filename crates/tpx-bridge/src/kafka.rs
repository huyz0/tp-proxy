//! The `rdkafka` implementation of [`Producer`]: idempotent, `acks=all`,
//! keyed by physical namespace, so one namespace's records stay in order on
//! one partition.

use std::collections::BTreeMap;
use std::time::Duration;

use rdkafka::ClientConfig;
use rdkafka::error::{KafkaError, RDKafkaErrorCode};
use rdkafka::message::{Header, OwnedHeaders};
use rdkafka::producer::{FutureProducer, FutureRecord};
use tpx_core::capture::{Ack, CaptureRecord, ProduceError, Producer, Topic};

/// Extra `librdkafka` settings. They can hold a SASL password or a key
/// file's passphrase, so `Debug` names the keys and never the values.
#[derive(Clone, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(transparent)]
pub struct Settings(pub BTreeMap<String, String>);

impl std::fmt::Debug for Settings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_set().entries(self.0.keys()).finish()
    }
}

/// What the producer connects to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KafkaConfig {
    /// `bootstrap.servers`.
    pub brokers: String,
    /// The main topic.
    pub topic: String,
    /// The dead-letter topic.
    pub dead_letter_topic: String,
    /// The largest record value plus headers, `message.max.bytes`; the
    /// brokers' limit must be at least this.
    pub max_message_bytes: usize,
    /// More `librdkafka` settings. They override [`COMPRESSION_DEFAULTS`]; the
    /// idempotence and ack settings are set after these and cannot be
    /// overridden.
    pub extra: Settings,
}

/// A Kafka producer.
pub struct KafkaProducer {
    inner: FutureProducer,
    topic: String,
    dead_letter_topic: String,
}

impl std::fmt::Debug for KafkaProducer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KafkaProducer")
            .field("topic", &self.topic)
            .field("dead_letter_topic", &self.dead_letter_topic)
            .finish_non_exhaustive()
    }
}

/// Settings applied before [`KafkaConfig::extra`], which may override them
/// (ADR 0036). Records are JSON, mostly vectors written as decimals: zstd
/// level 1 makes a batch of them about 2.7 times smaller (3.7 for small
/// writes), at a better ratio and speed than its default level 3. The cost
/// is bridge CPU, about a core per 150 to 280 MB/s of inline records; a
/// sender that falls behind fills the spool, which slows captured writes,
/// so a bridge short of CPU sets `compression.type` to `lz4` or `none`.
pub const COMPRESSION_DEFAULTS: [(&str, &str); 2] =
    [("compression.type", "zstd"), ("compression.level", "1")];

/// The client settings for `c`, in the order they are applied.
#[must_use]
pub fn settings(c: &KafkaConfig) -> Vec<(String, String)> {
    let mut s: Vec<(String, String)> = COMPRESSION_DEFAULTS
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .chain(c.extra.0.iter().map(|(k, v)| (k.clone(), v.clone())))
        .collect();
    for (k, v) in [
        ("bootstrap.servers", c.brokers.clone()),
        ("message.max.bytes", c.max_message_bytes.to_string()),
        // Exactly once per producer session and ordered per partition:
        // idempotence implies acks=all and at most 5 in flight.
        ("enable.idempotence", "true".into()),
        ("acks", "all".into()),
        ("max.in.flight.requests.per.connection", "5".into()),
        // A record is retried until it is acknowledged; the spool keeps it
        // across restarts, so nothing gives up on it here.
        ("message.timeout.ms", "0".into()),
        ("linger.ms", "2".into()),
    ] {
        s.push((k.to_owned(), v));
    }
    s
}

impl KafkaProducer {
    /// A producer for `c`. Connecting is lazy: this succeeds with no broker
    /// up.
    ///
    /// # Errors
    ///
    /// `librdkafka` refused a setting.
    pub fn new(c: &KafkaConfig) -> Result<Self, ProduceError> {
        let mut cfg = ClientConfig::new();
        for (k, v) in settings(c) {
            cfg.set(k, v);
        }
        let inner: FutureProducer = cfg
            .create()
            .map_err(|e| ProduceError::Rejected(config_error(&e)))?;
        Ok(Self {
            inner,
            topic: c.topic.clone(),
            dead_letter_topic: c.dead_letter_topic.clone(),
        })
    }

    /// Wait up to `timeout` for every queued record to be acknowledged.
    pub fn flush(&self, timeout: Duration) {
        let _ = rdkafka::producer::Producer::flush(&self.inner, timeout);
    }
}

/// A client creation error, naming a refused setting by its key only:
/// `rdkafka` prints the value, librdkafka's description may quote it, and an
/// extra setting can be a SASL password or a key passphrase.
fn config_error(e: &KafkaError) -> String {
    match e {
        KafkaError::ClientConfig(_, _, key, _) => format!("kafka setting `{key}` refused"),
        other => other.to_string(),
    }
}

/// Only a record no broker will ever take is `Rejected`, which the sender
/// releases; anything else (a fatal idempotent producer, an unknown topic,
/// a broker away) is `Failed` and retried, so the spool keeps the record.
fn produce_error(e: &KafkaError) -> ProduceError {
    match e.rdkafka_error_code() {
        Some(RDKafkaErrorCode::QueueFull) => ProduceError::Full,
        Some(
            RDKafkaErrorCode::MessageSizeTooLarge
            | RDKafkaErrorCode::InvalidMessageSize
            | RDKafkaErrorCode::InvalidMessage,
        ) => ProduceError::Rejected(e.to_string()),
        _ => ProduceError::Failed(e.to_string()),
    }
}

impl Producer for KafkaProducer {
    fn enqueue(&self, topic: Topic, record: &CaptureRecord) -> Result<Ack, ProduceError> {
        let name = match topic {
            Topic::Mutations => &self.topic,
            Topic::DeadLetter => &self.dead_letter_topic,
        };
        let pairs = record.headers();
        let headers = pairs.iter().fold(OwnedHeaders::new(), |h, (k, v)| {
            h.insert(Header {
                key: k,
                value: Some(v.as_bytes()),
            })
        });
        let r = FutureRecord::to(name)
            .key(record.key())
            .payload(&record.value)
            .headers(headers);
        let delivery = self
            .inner
            .send_result(r)
            .map_err(|(e, _)| produce_error(&e))?;
        Ok(Ack::new(async move {
            match delivery.await {
                Ok(Ok(_)) => Ok(()),
                Ok(Err((e, _))) => Err(produce_error(&e)),
                Err(_) => Err(ProduceError::Failed("the producer was dropped".into())),
            }
        }))
    }
}

#[cfg(test)]
mod tests {
    use std::time::UNIX_EPOCH;

    use tpx_core::capture::RecordMeta;
    use tpx_core::{LogicalNamespace, PhysicalNamespace, Region, Route, TenantId};

    use super::*;

    fn config() -> KafkaConfig {
        KafkaConfig {
            brokers: "127.0.0.1:1".into(),
            topic: "tpx.mutations".into(),
            dead_letter_topic: "tpx.mutations.dlq".into(),
            max_message_bytes: 1_000,
            extra: Settings(
                [
                    ("client.id".to_owned(), "tpx-bridge-test".to_owned()),
                    ("acks".to_owned(), "0".to_owned()),
                ]
                .into(),
            ),
        }
    }

    fn record(len: usize) -> CaptureRecord {
        CaptureRecord {
            meta: RecordMeta {
                request_id: "r".into(),
                record_id: None,
                tenant: TenantId::parse("acme").unwrap(),
                logical: LogicalNamespace::parse("orders").unwrap(),
                physical: PhysicalNamespace::parse("t_acme__orders").unwrap(),
                region: Region::parse("b").unwrap(),
                route: Route::Write,
                method: "POST".into(),
                captured_at: UNIX_EPOCH,
                status: Some(200),
                content_type: None,
                claim_check: None,
                dead_letter: None,
            },
            value: vec![b'x'; len],
        }
    }

    /// A refused setting is named by its key; its value, which can be a
    /// password, never reaches the error.
    #[test]
    fn a_refused_setting_is_named_without_its_value() {
        let mut c = config();
        c.extra
            .0
            .insert("socket.timeout.ms".into(), "hunter2-secret".into());
        let err = KafkaProducer::new(&c).unwrap_err().to_string();
        assert!(err.contains("`socket.timeout.ms`"), "{err}");
        assert!(!err.contains("hunter2"), "{err}");
    }

    #[test]
    fn idempotence_and_acks_cannot_be_overridden() {
        let s = settings(&config());
        let last = |k: &str| {
            s.iter()
                .rev()
                .find(|(n, _)| n == k)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(last("acks"), Some("all"));
        assert_eq!(last("enable.idempotence"), Some("true"));
        assert_eq!(last("client.id"), Some("tpx-bridge-test"));
        assert_eq!(last("message.max.bytes"), Some("1000"));
    }

    /// P13-AC11: the producer is configured for zstd level 1, librdkafka
    /// accepts it (built without zstd, `new` fails), and an operator's
    /// `kafka` settings choose another codec or none.
    #[test]
    fn p13_ac11_records_are_zstd_by_default_and_the_codec_is_the_operators() {
        let last = |s: &[(String, String)], k: &str| {
            s.iter().rev().find(|(n, _)| n == k).map(|(_, v)| v.clone())
        };
        let s = settings(&config());
        assert_eq!(last(&s, "compression.type").as_deref(), Some("zstd"));
        assert_eq!(last(&s, "compression.level").as_deref(), Some("1"));
        KafkaProducer::new(&config()).unwrap().flush(Duration::ZERO);
        let mut c = config();
        c.extra.0.insert("compression.type".into(), "none".into());
        assert_eq!(
            last(&settings(&c), "compression.type").as_deref(),
            Some("none")
        );
        KafkaProducer::new(&c).unwrap().flush(Duration::ZERO);
    }

    #[tokio::test]
    async fn a_record_over_the_message_limit_is_refused_at_once() {
        let p = KafkaProducer::new(&config()).unwrap();
        assert!(format!("{p:?}").contains("tpx.mutations.dlq"));
        let e = p.enqueue(Topic::Mutations, &record(5_000)).unwrap_err();
        assert!(
            matches!(&e, ProduceError::Rejected(m) if m.contains("too large")),
            "{e}"
        );
        drop(p.enqueue(Topic::DeadLetter, &record(10)).unwrap());
        p.flush(Duration::ZERO);
    }

    #[test]
    fn debug_names_settings_but_never_their_values() {
        let mut c = config();
        c.extra.0.insert("sasl.password".into(), "hunter2".into());
        let s = format!("{c:?}");
        assert!(s.contains("sasl.password"), "{s}");
        assert!(!s.contains("hunter2"), "{s}");
    }

    #[test]
    fn a_bad_setting_is_refused() {
        let mut c = config();
        c.extra.0.insert("no.such.setting".into(), "1".into());
        assert!(matches!(
            KafkaProducer::new(&c),
            Err(ProduceError::Rejected(_))
        ));
        let of = |c| produce_error(&KafkaError::MessageProduction(c));
        assert_eq!(of(RDKafkaErrorCode::QueueFull), ProduceError::Full);
        assert!(matches!(
            of(RDKafkaErrorCode::MessageSizeTooLarge),
            ProduceError::Rejected(_)
        ));
        // Never released: the spool keeps these until they go through.
        for c in [
            RDKafkaErrorCode::Fatal,
            RDKafkaErrorCode::UnknownTopic,
            RDKafkaErrorCode::UnknownTopicOrPartition,
            RDKafkaErrorCode::BrokerTransportFailure,
        ] {
            assert!(matches!(of(c), ProduceError::Failed(_)), "{c:?}");
        }
    }
}
