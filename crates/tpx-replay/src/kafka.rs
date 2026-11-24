//! The `rdkafka` [`Source`]: every partition of the topic assigned to one
//! consumer in the job's group, so the group's committed offsets are the
//! checkpoint and nothing rebalances under a running job. A partition with
//! committed offsets resumes from them; one without begins at the job's
//! `start`. With `stop: now` each partition ends at the high watermark read
//! when the job opened.

use std::collections::BTreeMap;
use std::time::Duration;

use rdkafka::consumer::{CommitMode, Consumer as _, StreamConsumer};
use rdkafka::error::{KafkaError, RDKafkaErrorCode};
use rdkafka::message::{Headers as _, Message as _};
use rdkafka::{ClientConfig, Offset, TopicPartitionList};

use crate::config::{Job, KafkaSettings, Start, Stop};
use crate::record::Polled;
use crate::source::{Source, SourceError, Wait};

/// How long a metadata, watermark or offset query may take.
pub const QUERY_TIMEOUT: Duration = Duration::from_secs(10);

/// How often a quiet partition's position is checked against its end, so
/// a stop position past a control record or a compacted gap is reached.
pub const IDLE_CHECK: Duration = Duration::from_millis(250);

/// How many times a group coordinator that is moving or loading is
/// waited out before the job gives up.
pub const COORDINATOR_ATTEMPTS: u32 = 10;

fn err(e: impl std::fmt::Display) -> SourceError {
    SourceError(e.to_string())
}

/// The broker's answer while a group's coordinator is elected, moved or
/// loading its offsets: a broker that has just started, or failed over,
/// gives it for a while to every group.
fn coordinator_settling(e: &KafkaError) -> bool {
    matches!(
        e.rdkafka_error_code(),
        Some(
            RDKafkaErrorCode::NotCoordinator
                | RDKafkaErrorCode::CoordinatorLoadInProgress
                | RDKafkaErrorCode::CoordinatorNotAvailable
        )
    )
}

/// The group's committed offsets, waiting out a settling coordinator with
/// a backoff of 100 ms per attempt (4.5 s in all). Only at startup, before
/// any record is read, so the blocking wait delays nothing else.
fn committed(
    consumer: &StreamConsumer,
    tpl: &TopicPartitionList,
) -> Result<TopicPartitionList, SourceError> {
    let mut attempt = 1;
    loop {
        match consumer.committed_offsets(tpl.clone(), QUERY_TIMEOUT) {
            Err(e) if coordinator_settling(&e) && attempt < COORDINATOR_ATTEMPTS => {
                std::thread::sleep(Duration::from_millis(100) * attempt);
                attempt += 1;
            }
            r => return r.map_err(err),
        }
    }
}

/// The consumer settings for `job`, in the order they are applied: the
/// job's extras first, then the ones the checkpoint depends on.
#[must_use]
pub fn settings(brokers: &str, group: &str, extra: &KafkaSettings) -> Vec<(String, String)> {
    let mut s: Vec<(String, String)> = extra
        .0
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    for (k, v) in [
        ("bootstrap.servers", brokers),
        ("group.id", group),
        ("enable.auto.commit", "false"),
        ("enable.auto.offset.store", "false"),
        ("isolation.level", "read_committed"),
        ("auto.offset.reset", "earliest"),
    ] {
        s.push((k.to_owned(), v.to_owned()));
    }
    s
}

fn consumer(settings: &[(String, String)]) -> Result<StreamConsumer, SourceError> {
    let mut c = ClientConfig::new();
    for (k, v) in settings {
        c.set(k, v);
    }
    c.create().map_err(|e| err(config_error(&e)))
}

/// A client creation error, naming a refused setting by its key only:
/// `rdkafka` prints the value, and librdkafka's description may quote it,
/// and a `kafka` extra can be a SASL password.
fn config_error(e: &rdkafka::error::KafkaError) -> String {
    match e {
        rdkafka::error::KafkaError::ClientConfig(_, _, key, _) => {
            format!("kafka setting `{key}` refused")
        }
        other => other.to_string(),
    }
}

/// The topic's partitions and their (low, high) watermarks.
fn watermarks(c: &StreamConsumer, topic: &str) -> Result<BTreeMap<i32, (i64, i64)>, SourceError> {
    let md = c.fetch_metadata(Some(topic), QUERY_TIMEOUT).map_err(err)?;
    let t = md
        .topics()
        .iter()
        .find(|t| t.name() == topic)
        .ok_or_else(|| err(format!("topic {topic} not found")))?;
    if let Some(e) = t.error() {
        return Err(err(format!("topic {topic}: {e:?}")));
    }
    let mut out = BTreeMap::new();
    for p in t.partitions() {
        let w = c
            .fetch_watermarks(topic, p.id(), QUERY_TIMEOUT)
            .map_err(err)?;
        out.insert(p.id(), w);
    }
    Ok(out)
}

/// The offset each partition would give its next record: the `offsets`
/// subcommand's output, and a valid `start.offsets_file`.
///
/// # Errors
///
/// The brokers cannot be reached, or the topic does not exist.
pub fn end_offsets(job: &Job) -> Result<BTreeMap<i32, i64>, SourceError> {
    let c = consumer(&settings(&job.brokers, &job.group(), &job.kafka))?;
    Ok(watermarks(&c, &job.topic)?
        .into_iter()
        .map(|(p, (_, high))| (p, high))
        .collect())
}

/// A job's records from Kafka.
pub struct KafkaSource {
    consumer: StreamConsumer,
    topic: String,
    /// Where each partition began reading in this run.
    start: BTreeMap<i32, i64>,
    /// One past the last record read, per partition.
    position: BTreeMap<i32, i64>,
    /// With `stop: now`, the end of each partition.
    ends: Option<BTreeMap<i32, i64>>,
}

impl std::fmt::Debug for KafkaSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KafkaSource")
            .field("topic", &self.topic)
            .field("start", &self.start)
            .field("ends", &self.ends)
            .finish_non_exhaustive()
    }
}

fn start_offset(start: &Start, p: i32, low: i64, by_time: Option<&BTreeMap<i32, i64>>) -> i64 {
    match start {
        Start::Earliest => low,
        Start::Offsets(m) => m.get(&p).copied().unwrap_or(low).max(low),
        Start::Timestamp(_) => by_time.and_then(|m| m.get(&p).copied()).unwrap_or(low),
    }
}

/// The offset a time lookup answered, or the end of the partition when no
/// record is at or after the time.
fn time_offset(
    found: Offset,
    end: impl FnOnce() -> Result<i64, SourceError>,
) -> Result<i64, SourceError> {
    match found {
        Offset::Offset(o) if o >= 0 => Ok(o),
        _ => end(),
    }
}

impl KafkaSource {
    /// Connect, find where each partition resumes, and assign them all.
    ///
    /// # Errors
    ///
    /// The brokers cannot be reached, the topic does not exist, or the
    /// committed offsets cannot be read.
    pub fn open(job: &Job) -> Result<Self, SourceError> {
        let consumer = consumer(&settings(&job.brokers, &job.group(), &job.kafka))?;
        let marks = watermarks(&consumer, &job.topic)?;
        let mut tpl = TopicPartitionList::new();
        for p in marks.keys() {
            tpl.add_partition(&job.topic, *p);
        }
        let committed = committed(&consumer, &tpl)?;
        let by_time = match &job.start {
            Start::Timestamp(t) => Some(Self::by_time(&consumer, &job.topic, *t)?),
            _ => None,
        };
        let mut assign = TopicPartitionList::new();
        let mut start = BTreeMap::new();
        for (p, (low, high)) in &marks {
            let resumed = committed
                .find_partition(&job.topic, *p)
                .and_then(|e| match e.offset() {
                    Offset::Offset(o) => Some(o),
                    _ => None,
                });
            let at = resumed
                .unwrap_or_else(|| start_offset(&job.start, *p, *low, by_time.as_ref()))
                .clamp(*low, *high);
            assign
                .add_partition_offset(&job.topic, *p, Offset::Offset(at))
                .map_err(err)?;
            start.insert(*p, at);
        }
        consumer.assign(&assign).map_err(err)?;
        let ends = (job.stop == Stop::Now)
            .then(|| marks.iter().map(|(p, (_, high))| (*p, *high)).collect());
        Ok(Self {
            consumer,
            topic: job.topic.clone(),
            position: start.clone(),
            start,
            ends,
        })
    }

    fn by_time(
        c: &StreamConsumer,
        topic: &str,
        t: std::time::SystemTime,
    ) -> Result<BTreeMap<i32, i64>, SourceError> {
        let ms = t
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(err)?
            .as_millis();
        let ms = i64::try_from(ms).map_err(err)?;
        let mut tpl = TopicPartitionList::new();
        for p in watermarks(c, topic)?.keys() {
            tpl.add_partition_offset(topic, *p, Offset::Offset(ms))
                .map_err(err)?;
        }
        let found = c.offsets_for_times(tpl, QUERY_TIMEOUT).map_err(err)?;
        let mut out = BTreeMap::new();
        for e in found.elements() {
            let at = time_offset(e.offset(), || {
                c.fetch_watermarks(topic, e.partition(), QUERY_TIMEOUT)
                    .map(|(_, high)| high)
                    .map_err(err)
            })?;
            out.insert(e.partition(), at);
        }
        Ok(out)
    }

    /// Where each partition began reading in this run.
    #[must_use]
    pub const fn start(&self) -> &BTreeMap<i32, i64> {
        &self.start
    }

    fn done(&self) -> bool {
        self.ends.as_ref().is_some_and(|ends| {
            ends.iter()
                .all(|(p, end)| self.position.get(p).copied().unwrap_or(0) >= *end)
        })
    }

    /// Catch the positions up with the consumer's own, which move past
    /// control records the stream never hands over.
    fn sync_positions(&mut self) {
        if let Ok(tpl) = self.consumer.position() {
            for e in tpl.elements_for_topic(&self.topic) {
                if let Offset::Offset(o) = e.offset() {
                    let at = self.position.entry(e.partition()).or_insert(o);
                    *at = (*at).max(o);
                }
            }
        }
    }
}

impl Source for KafkaSource {
    async fn next(&mut self) -> Result<Option<Polled>, SourceError> {
        loop {
            if self.done() {
                return Ok(None);
            }
            let got = tokio::time::timeout(IDLE_CHECK, self.consumer.recv()).await;
            let Ok(m) = got else {
                self.sync_positions();
                continue;
            };
            let m = m.map_err(err)?;
            let (p, o) = (m.partition(), m.offset());
            let at = self.position.entry(p).or_insert(0);
            *at = (*at).max(o.saturating_add(1));
            if self
                .ends
                .as_ref()
                .and_then(|e| e.get(&p))
                .is_some_and(|end| o >= *end)
            {
                continue;
            }
            let headers = m.headers().map_or_else(Vec::new, |hs| {
                hs.iter()
                    .map(|h| (h.key.to_owned(), h.value.unwrap_or_default().to_vec()))
                    .collect()
            });
            return Ok(Some(Polled {
                partition: p,
                offset: o,
                key: m.key().unwrap_or_default().to_vec(),
                headers,
                value: m.payload().unwrap_or_default().to_vec(),
            }));
        }
    }

    fn commit(&mut self, next: &BTreeMap<i32, i64>, wait: Wait) -> Result<(), SourceError> {
        let mut tpl = TopicPartitionList::new();
        for (p, o) in next {
            tpl.add_partition_offset(&self.topic, *p, Offset::Offset(*o))
                .map_err(err)?;
        }
        let mode = match wait {
            Wait::Background => CommitMode::Async,
            Wait::Sync => CommitMode::Sync,
        };
        self.consumer.commit(&tpl, mode).map_err(err)
    }

    fn lag(&self, next: &BTreeMap<i32, i64>) -> u64 {
        let Ok(marks) = watermarks(&self.consumer, &self.topic) else {
            return 0;
        };
        marks
            .iter()
            .map(|(p, (_, high))| {
                let at = next
                    .get(p)
                    .or_else(|| self.start.get(p))
                    .copied()
                    .unwrap_or(0);
                u64::try_from(high - at).unwrap_or(0)
            })
            .sum()
    }
}

#[cfg(test)]
#[path = "kafka_tests.rs"]
mod tests;
