//! The runner: reads records, keeps one write in flight per target
//! namespace, applies them, and commits each partition up to its first
//! unfinished record. A stop reads nothing more, lets what is in flight
//! finish, commits and returns. On a signal it also runs the queued records
//! below the highest offset already started in their partition, so the
//! commit passes every record another lane applied and a restart applies
//! nothing twice. A failure under `on_failure: stop` stays open, so a
//! restart sends it again, and with it any later record of the same
//! partition that another lane had applied (at-least-once). A signal waits
//! at most [`STOP_GRACE`] for writes in flight (a retry against a proxy
//! that stays away would otherwise hold the job until the container is
//! killed); after it, they are abandoned uncommitted, so a restart sends
//! them again.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::{Pin, pin};
use std::time::Duration;

use futures_util::StreamExt as _;
use futures_util::stream::FuturesUnordered;
use tpx_core::LogicalNamespace;
use tpx_core::capture::CaptureRecord;

use crate::apply::apply;
use crate::checkpoint::{Tracker, Window};
use crate::claim::Claims;
use crate::config::{Job, OnFailure};
use crate::lanes::Lanes;
use crate::outcome::{Failure, Outcome, Skip, Stopped, Summary, Verdict};
use crate::record::{Polled, Selected};
use crate::send::Transport;
use crate::source::{Source, Wait};

/// Where outcomes go.
pub trait Sink {
    /// One selected record's outcome, in completion order.
    fn outcome(&mut self, o: &Outcome);
}

impl Sink for Vec<Outcome> {
    fn outcome(&mut self, o: &Outcome) {
        self.push(o.clone());
    }
}

/// How often the checkpoint is committed while running.
pub const COMMIT_EVERY: Duration = Duration::from_secs(1);

/// How long a signal waits for writes in flight before abandoning them:
/// under Kubernetes' default 30 s termination grace, leaving time for the
/// final commit.
pub const STOP_GRACE: Duration = Duration::from_secs(20);

/// Records read ahead and waiting in lanes, at most.
pub const READ_AHEAD: usize = 4096;

/// A record waiting in its lane.
struct Pending {
    partition: i32,
    offset: i64,
    record: Box<CaptureRecord>,
    target: LogicalNamespace,
}

fn outcome(p: &Pending, verdict: Verdict) -> Outcome {
    let m = &p.record.meta;
    Outcome {
        partition: p.partition,
        offset: p.offset,
        request_id: Some(m.request_id.clone()),
        route: Some(m.route),
        source: Some(m.physical.as_str().to_owned()),
        target: Some(p.target.as_str().to_owned()),
        verdict,
    }
}

fn bare(p: &Polled, failure: Failure) -> Outcome {
    Outcome {
        partition: p.partition,
        offset: p.offset,
        request_id: None,
        route: None,
        source: None,
        target: None,
        verdict: Verdict::Failed(failure),
    }
}

struct State<'s> {
    tracker: Tracker,
    window: Window,
    summary: Summary,
    stopping: Option<Stopped>,
    /// Per partition, the highest offset started.
    started: BTreeMap<i32, i64>,
    sink: &'s mut dyn Sink,
    on_failure: OnFailure,
}

/// One tick per record start allowed by `rate_per_second`, no bursts.
fn rate_limit(job: &Job) -> Option<tokio::time::Interval> {
    job.rate_per_second.map(|r| {
        let mut i = tokio::time::interval(Duration::from_secs_f64(1.0 / r));
        i.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        i
    })
}

impl<'s> State<'s> {
    fn new(job: &Job, sink: &'s mut dyn Sink) -> Self {
        Self {
            tracker: Tracker::default(),
            window: Window::new(job.dedupe_window),
            summary: Summary::new(),
            stopping: None,
            started: BTreeMap::new(),
            sink,
            on_failure: job.on_failure,
        }
    }

    /// Report `o`, and finish its record unless it holds the job.
    fn end(&mut self, o: &Outcome) {
        self.summary.count(&o.verdict);
        self.sink.outcome(o);
        let holds = matches!(o.verdict, Verdict::Failed(_)) && self.on_failure == OnFailure::Stop;
        if holds {
            self.stopping.get_or_insert(Stopped::Failure);
        } else {
            self.tracker.finish(o.partition, o.offset);
        }
    }

    /// Take in a record read from the source.
    fn read(&mut self, p: &Polled, job: &Job, lanes: &mut Lanes<Pending>) {
        self.tracker.seen(p.partition, p.offset);
        match job.source.select(p) {
            Selected::Ignored => {
                self.summary.ignored += 1;
                self.tracker.finish(p.partition, p.offset);
            }
            Selected::Undecodable(_) => self.end(&bare(p, Failure::Undecodable)),
            Selected::NotReplayable => self.end(&bare(p, Failure::NotReplayable)),
            Selected::Chosen { record, target } => {
                let pending = Pending {
                    partition: p.partition,
                    offset: p.offset,
                    record,
                    target,
                };
                if self.window.first(pending.record.meta.dedupe_key()) {
                    let lane = pending.target.as_str().to_owned();
                    lanes.push(&lane, pending);
                } else {
                    self.end(&outcome(&pending, Verdict::Skipped(Skip::Duplicate)));
                }
            }
        }
    }

    /// Commit the checkpoint if it moved. A failed commit is tried again
    /// at the next one.
    fn commit<S: Source>(
        &self,
        source: &mut S,
        last: &mut BTreeMap<i32, i64>,
    ) -> Result<(), crate::source::SourceError> {
        let now = self.tracker.committable();
        if now != *last {
            source.commit(&now, Wait::Background)?;
            *last = now;
        }
        Ok(())
    }

    /// The final commit, waited for and sent even if unchanged: a
    /// background commit before it may have been lost.
    fn commit_final<S: Source>(&self, source: &mut S) -> Result<(), crate::source::SourceError> {
        let now = self.tracker.committable();
        if now.is_empty() {
            return Ok(());
        }
        source.commit(&now, Wait::Sync)
    }

    /// Whether queued records may start: while running, and after a
    /// signal for those [`State::settle`] kept.
    fn may_start(&self) -> bool {
        matches!(self.stopping, None | Some(Stopped::Signal))
    }

    /// After a stop, drop the queued records a restart will read again.
    fn settle(&self, lanes: &mut Lanes<Pending>) {
        match self.stopping {
            None => {}
            Some(Stopped::Signal) => {
                let started = &self.started;
                lanes.retain_queued(|p| started.get(&p.partition).is_some_and(|s| p.offset < *s));
            }
            Some(_) => {
                lanes.drain_queued();
            }
        }
    }
}

/// Run `job` until its stop position, a failure under `on_failure: stop`,
/// or `stop` resolving.
pub async fn run<S: Source, T: Transport>(
    job: &Job,
    source: &mut S,
    transport: &T,
    claims: &dyn Claims,
    sink: &mut dyn Sink,
    stop: impl Future<Output = ()>,
) -> Summary {
    let mut st = State::new(job, sink);
    let mut lanes: Lanes<Pending> = Lanes::new(job.max_in_flight);
    let mut flying = FuturesUnordered::new();
    let mut ended = false;
    let mut committed = BTreeMap::new();
    let mut commit_tick = tokio::time::interval(COMMIT_EVERY);
    let mut rate = rate_limit(job);
    let mut token = rate.is_none();
    let mut stop = pin!(stop);
    let mut grace: Option<Pin<Box<tokio::time::Sleep>>> = None;
    let mut abandoned = 0;
    loop {
        while st.may_start() && token {
            let Some((lane, p)) = lanes.start() else {
                break;
            };
            token = rate.is_none();
            let s = st.started.entry(p.partition).or_insert(p.offset);
            *s = (*s).max(p.offset);
            flying.push(async move {
                let v = apply(job, transport, claims, &p.record, &p.target).await;
                (lane, p, v)
            });
        }
        if flying.is_empty() && lanes.queued() == 0 && (st.stopping.is_some() || ended) {
            break;
        }
        let reading = !ended && st.stopping.is_none() && lanes.queued() < READ_AHEAD;
        let want_token = !token && lanes.queued() > 0 && st.may_start();
        tokio::select! {
            Some((lane, p, v)) = flying.next(), if !flying.is_empty() => {
                lanes.done(&lane);
                st.end(&outcome(&p, v));
            }
            r = source.next(), if reading => match r {
                Ok(Some(p)) => st.read(&p, job, &mut lanes),
                Ok(None) => ended = true,
                Err(e) => {
                    st.stopping.get_or_insert(Stopped::Failure);
                    st.summary.error = Some(e.to_string());
                }
            },
            () = async { if let Some(r) = rate.as_mut() { r.tick().await; } }, if want_token => token = true,
            _ = commit_tick.tick() => drop(st.commit(source, &mut committed)),
            () = &mut stop, if st.stopping.is_none() => {
                st.stopping = Some(Stopped::Signal);
                grace = Some(Box::pin(tokio::time::sleep(STOP_GRACE)));
            }
            () = async { if let Some(g) = grace.as_mut() { g.await; } }, if grace.is_some() => {
                // Dropping the futures cancels their retries; their records
                // stay open, so the commit stops before them.
                abandoned = u64::try_from(flying.len()).unwrap_or(u64::MAX);
                break;
            }
        }
        st.settle(&mut lanes);
    }
    drop(flying);
    finish(st, source, abandoned)
}

/// The final commit and the summary.
fn finish<S: Source>(st: State<'_>, source: &mut S, abandoned: u64) -> Summary {
    let last = st.commit_final(source);
    let mut summary = st.summary;
    summary.abandoned = abandoned;
    summary.stopped = st.stopping.unwrap_or(Stopped::End);
    if let Err(e) = last {
        // Without its checkpoint the next run repeats this one's work.
        summary.stopped = Stopped::Failure;
        summary.error.get_or_insert(format!("commit: {e}"));
    }
    summary.lag = source.lag(&st.tracker.committable());
    summary
}

#[cfg(test)]
#[path = "run_tests.rs"]
mod tests;

#[cfg(test)]
#[path = "run_failure_tests.rs"]
mod failure_tests;

#[cfg(test)]
#[path = "run_stop_tests.rs"]
mod stop_tests;
