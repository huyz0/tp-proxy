//! The driver: records from any stream, applied at least once. Repeats of
//! a request id inside the window are skipped (capture is at least once,
//! P09); one write is in flight per target namespace, so a namespace's
//! writes land in the order they were captured, and many namespaces run at
//! once; per partition, the checkpoint is the first record not finished,
//! so a restart from it applies nothing it skipped. The caller reads the
//! stream (a Kafka consumer, a file) and commits the checkpoints it is
//! handed.

use std::collections::BTreeMap;
use std::fmt;

use futures_util::stream::FuturesUnordered;
use futures_util::{Stream, StreamExt as _};
use tpx_core::capture::CaptureRecord;
use tpx_core::{LogicalNamespace, Resolver};

use crate::apply::Applier;
use crate::checkpoint::{Tracker, Window};
use crate::lanes::Lanes;
use crate::outcome::{Skip, Verdict};
use crate::transport::Transport;

/// One record to apply, with where it was read. Dedupe is by request
/// id alone: one record fanned out to two targets in one run is applied
/// to the first only, so run one drive per target.
#[derive(Clone)]
pub struct Entry {
    /// Its partition.
    pub partition: i32,
    /// Its offset in the partition.
    pub offset: i64,
    /// The record.
    pub record: CaptureRecord,
    /// The logical namespace to apply it to.
    pub target: LogicalNamespace,
}

impl fmt::Debug for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Entry")
            .field("partition", &self.partition)
            .field("offset", &self.offset)
            .field("record", &self.record)
            .field("target", &self.target)
            .finish()
    }
}

/// What a failed record does to the run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnFailure {
    /// Stop reading; the record stays open, so a restart applies it again.
    Stop,
    /// Report it and go on; the checkpoint passes it.
    Skip,
}

/// How a run drives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DriveOptions {
    /// Namespaces with a write in flight, at most (at least 1).
    pub max_in_flight: usize,
    /// Recent request ids remembered.
    pub dedupe_window: usize,
    /// What a failure does.
    pub on_failure: OnFailure,
}

impl Default for DriveOptions {
    fn default() -> Self {
        Self {
            max_in_flight: 64,
            dedupe_window: 100_000,
            on_failure: OnFailure::Stop,
        }
    }
}

/// Records read ahead and waiting in lanes, at most.
pub const READ_AHEAD: usize = 4096;

/// One record's end.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Done {
    /// Its partition.
    pub partition: i32,
    /// Its offset.
    pub offset: i64,
    /// Its request id.
    pub request_id: String,
    /// The target logical namespace.
    pub target: String,
    /// What happened.
    pub verdict: Verdict,
}

/// Where a run reports.
pub trait Sink {
    /// One record's end, in completion order.
    fn done(&mut self, d: &Done);
    /// Per partition seen, the offset to resume from, whenever it moves.
    fn checkpoint(&mut self, offsets: &BTreeMap<i32, i64>);
}

/// A run's totals.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Summary {
    /// Records applied.
    pub applied: u64,
    /// Records skipped.
    pub skipped: u64,
    /// Records failed.
    pub failed: u64,
    /// True when a failure under [`OnFailure::Stop`] ended the run.
    pub stopped_on_failure: bool,
}

struct Run<'s> {
    tracker: Tracker,
    window: Window,
    summary: Summary,
    last: BTreeMap<i32, i64>,
    on_failure: OnFailure,
    sink: &'s mut dyn Sink,
}

impl Run<'_> {
    fn end(&mut self, e: &Entry, verdict: Verdict) {
        match verdict {
            Verdict::Applied { .. } => self.summary.applied += 1,
            Verdict::Skipped(_) => self.summary.skipped += 1,
            Verdict::Failed(_) => self.summary.failed += 1,
        }
        let holds = matches!(verdict, Verdict::Failed(_)) && self.on_failure == OnFailure::Stop;
        self.sink.done(&Done {
            partition: e.partition,
            offset: e.offset,
            request_id: e.record.meta.request_id.clone(),
            target: e.target.as_str().to_owned(),
            verdict,
        });
        if holds {
            self.summary.stopped_on_failure = true;
        } else {
            self.tracker.finish(e.partition, e.offset);
        }
        self.checkpoint();
    }

    fn checkpoint(&mut self) {
        let now = self.tracker.committable();
        if now != self.last {
            self.sink.checkpoint(&now);
            self.last = now;
        }
    }
}

/// Apply every entry of `entries` through `applier`, until the stream
/// ends or a failure stops the run; what is in flight then finishes, and
/// what is queued is left for a restart.
pub async fn drive<R, T, S>(
    applier: &Applier<R, T>,
    entries: S,
    options: DriveOptions,
    sink: &mut dyn Sink,
) -> Summary
where
    R: Resolver,
    T: Transport,
    S: Stream<Item = Entry>,
{
    let mut run = Run {
        tracker: Tracker::default(),
        window: Window::new(options.dedupe_window),
        summary: Summary::default(),
        last: BTreeMap::new(),
        on_failure: options.on_failure,
        sink,
    };
    let mut entries = std::pin::pin!(entries);
    let mut lanes: Lanes<Entry> = Lanes::new(options.max_in_flight);
    let mut flying = FuturesUnordered::new();
    let mut ended = false;
    loop {
        if run.summary.stopped_on_failure {
            lanes.drain_queued();
        }
        while let Some((lane, e)) = lanes.start() {
            flying.push(async move {
                let v = applier.apply(&e.record, &e.target).await;
                (lane, e, v)
            });
        }
        let stopping = run.summary.stopped_on_failure;
        if flying.is_empty() && lanes.queued() == 0 && (ended || stopping) {
            break;
        }
        let reading = !ended && !stopping && lanes.queued() < READ_AHEAD;
        tokio::select! {
            Some((lane, e, v)) = flying.next(), if !flying.is_empty() => {
                lanes.done(&lane);
                run.end(&e, v);
            }
            next = entries.next(), if reading => match next {
                None => ended = true,
                Some(e) => {
                    run.tracker.seen(e.partition, e.offset);
                    if run.window.first(&e.record.meta.request_id) {
                        let lane = e.target.as_str().to_owned();
                        lanes.push(&lane, e);
                    } else {
                        run.end(&e, Verdict::Skipped(Skip::Duplicate));
                    }
                }
            },
        }
    }
    run.checkpoint();
    run.summary
}

#[cfg(test)]
#[path = "drive_tests.rs"]
mod tests;
