//! The Kafka seam: where records come from and where the checkpoint goes.
//! [`crate::kafka::KafkaSource`] is the real one; [`MemorySource`] is the
//! fake the runner's tests use.

use std::collections::BTreeMap;
use std::future::Future;

use crate::record::Polled;

/// The source failed; the message names no secret.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("kafka: {0}")]
pub struct SourceError(pub String);

/// Whether a commit waits for the broker's answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wait {
    /// Sent in the background: the periodic commits, which must not stall
    /// the loop. A lost one is covered by the next commit that moves the
    /// offsets; a job that has gone idle sends none until its final one,
    /// so after a crash it re-sends at most what it finished since the
    /// last commit the broker kept (at least once, deduplicated by
    /// request id).
    Background,
    /// Waited for: the final commit, whose failure fails the run.
    Sync,
}

/// Records in partition order, and their committed offsets.
pub trait Source {
    /// The next record, or `None` at the stop position. Cancel-safe: a
    /// dropped call loses no record.
    fn next(&mut self) -> impl Future<Output = Result<Option<Polled>, SourceError>> + Send;

    /// Commit `next`: per partition, the offset to resume from.
    ///
    /// # Errors
    ///
    /// The commit failed, or with [`Wait::Background`] could not be sent.
    fn commit(&mut self, next: &BTreeMap<i32, i64>, wait: Wait) -> Result<(), SourceError>;

    /// Records between `next` (or the start, for a partition it does not
    /// name) and the end of each partition.
    fn lag(&self, next: &BTreeMap<i32, i64>) -> u64;
}

/// A topic in memory: records per partition, a committed offset per
/// partition, and a stop position at the end of what it holds.
#[derive(Debug, Default)]
pub struct MemorySource {
    /// The records, each partition in offset order.
    pub parts: BTreeMap<i32, Vec<Polled>>,
    /// The committed offsets.
    pub committed: BTreeMap<i32, i64>,
    /// Every commit, in order.
    pub commits: Vec<BTreeMap<i32, i64>>,
    /// Where each partition is read from next.
    position: BTreeMap<i32, i64>,
    /// Fail the next `next` with this.
    pub fail_next: Option<SourceError>,
    /// Refuse every commit.
    pub fail_commits: bool,
    /// How each commit was asked to wait, in order.
    pub commit_waits: Vec<Wait>,
}

impl MemorySource {
    /// Append `p` to its partition at the next offset.
    pub fn push(&mut self, mut p: Polled) {
        let part = self.parts.entry(p.partition).or_default();
        p.offset = i64::try_from(part.len()).unwrap_or(i64::MAX);
        part.push(p);
    }

    /// Start reading again from the committed offsets, as a restarted job
    /// does.
    pub fn restart(&mut self) {
        self.position.clone_from(&self.committed);
    }
}

impl Source for MemorySource {
    async fn next(&mut self) -> Result<Option<Polled>, SourceError> {
        if let Some(e) = self.fail_next.take() {
            return Err(e);
        }
        // Round robin is not needed: partition order is all Kafka promises.
        for (p, records) in &self.parts {
            let at = self.position.entry(*p).or_insert(0);
            if let Some(r) = usize::try_from(*at).ok().and_then(|i| records.get(i)) {
                *at += 1;
                return Ok(Some(r.clone()));
            }
        }
        Ok(None)
    }

    fn commit(&mut self, next: &BTreeMap<i32, i64>, wait: Wait) -> Result<(), SourceError> {
        self.commit_waits.push(wait);
        if self.fail_commits {
            return Err(SourceError("commit refused".into()));
        }
        self.committed.extend(next);
        self.commits.push(next.clone());
        Ok(())
    }

    fn lag(&self, next: &BTreeMap<i32, i64>) -> u64 {
        self.parts
            .iter()
            .map(|(p, r)| {
                let len = i64::try_from(r.len()).unwrap_or(i64::MAX);
                u64::try_from(len - next.get(p).copied().unwrap_or(0)).unwrap_or(0)
            })
            .sum()
    }
}
