//! The bridge's tasks, joined by channels:
//!
//! receivers -> [`Event`] -> join -> [`ToRecord`] -> builder (claim check,
//! spool append and fsync) -> sender (Kafka, acks, watermark).
//!
//! The join decides each stream as it completes (ADR 0035), and one
//! builder spools in that order; the spool is a single log, and the sender
//! queues it to Kafka in that order.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use tokio::sync::{Notify, mpsc, oneshot};
use tokio::time::MissedTickBehavior;
use tpx_core::Clock;
use tpx_core::capture::{ProduceError, Producer, Topic};

use crate::acks::{Ack, Acks};
use crate::claim::ClaimStore;
use crate::join::{DropReason, Emit, Join, Limits, MirrorHead, MirrorId, Outcome, Payload};
use crate::metrics::Metrics;
use crate::record::{ToRecord, build};
use crate::room::Room;
use crate::spool::{Entry, Spool, SpoolError};

/// What the receivers tell the join.
#[derive(Debug)]
pub enum Event {
    /// A mirror's headers; the join answers with its handle, or `None` when
    /// full.
    Started {
        /// The write.
        head: MirrorHead,
        /// The answer.
        reply: oneshot::Sender<Option<MirrorId>>,
    },
    /// A mirror's whole body, in memory or already stored.
    Body {
        /// From `Started`.
        id: MirrorId,
        /// The body.
        body: Payload,
    },
    /// A mirror that will not complete.
    Aborted {
        /// From `Started`.
        id: MirrorId,
        /// Why.
        reason: DropReason,
    },
    /// A stream's outcome, from its trailers.
    Outcome(Outcome),
}

/// How often the join applies timeouts.
pub const TICK: Duration = Duration::from_millis(100);
/// Records the sender queues to Kafka before waiting for their acks.
pub const WINDOW: usize = 512;
/// Records the builder spools per fsync, at most.
pub const BATCH: usize = 256;
/// Pause after a failed send or claim-check put.
pub const BACKOFF: Duration = Duration::from_millis(200);

/// The shared pieces.
#[derive(Clone)]
pub struct Shared {
    /// Time for the join and for `captured-at`.
    pub clock: Arc<dyn Clock>,
    /// Counters.
    pub metrics: Arc<Metrics>,
    /// The spool, used from blocking tasks.
    pub spool: Arc<Mutex<Spool>>,
    /// Wakes the sender after an append.
    pub appended: Arc<Notify>,
    /// `tpx_bridge_gap_alert` turns 1 once the gap total passes this.
    pub gap_alert_threshold: u64,
    /// Capture streams waiting for their record to be spooled.
    pub acks: Acks,
    /// The spool's size, for admission.
    pub room: Room,
}

impl std::fmt::Debug for Shared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Shared").finish_non_exhaustive()
    }
}

fn count_emit(m: &Metrics, e: &Emit, gap_alert_threshold: u64) {
    match e {
        Emit::Dropped { reason, .. } => {
            m.inc("tpx_bridge_dropped_total", &[("reason", reason.as_str())]);
        }
        Emit::Gap { route } => {
            let r = route.map_or("unknown", tpx_core::Route::as_str);
            if m.gap(r, gap_alert_threshold) {
                tracing_like_error(
                    "capture gap over the alert threshold",
                    &"successful writes were not captured",
                );
            }
        }
        Emit::Publish { .. } | Emit::DeadLetter { .. } | Emit::Discard { .. } => {}
    }
}

/// A random number, from the seed std draws for each hash map.
fn random_u64() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    std::collections::hash_map::RandomState::new()
        .build_hasher()
        .finish()
}

/// The join task: runs until every event sender is gone.
pub async fn run_join(
    mut events: mpsc::Receiver<Event>,
    limits: Limits,
    shared: Shared,
    records: mpsc::Sender<ToRecord>,
    claims: ClaimStore,
) {
    let mut join = Join::numbered_from(limits, random_u64());
    let mut tick = tokio::time::interval(TICK);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            ev = events.recv() => {
                let now = shared.clock.now();
                match ev {
                    None => break,
                    Some(Event::Started { head, reply }) => {
                        let id = join.mirror_started(head, now);
                        if let (Some(id), Err(_)) = (id, reply.send(id)) {
                            // The handler is gone: nobody will finish this mirror.
                            join.mirror_aborted(id, DropReason::MirrorIncomplete, now);
                        }
                    }
                    Some(Event::Body { id, body }) => join.mirror_body(id, body, now),
                    Some(Event::Aborted { id, reason }) => join.mirror_aborted(id, reason, now),
                    Some(Event::Outcome(o)) => join.outcome(o, now),
                }
            }
            _ = tick.tick() => join.tick(shared.clock.now()),
        }
        for e in join.drain() {
            count_emit(&shared.metrics, &e, shared.gap_alert_threshold);
            if let Emit::Dropped { id: Some(id), .. } = &e {
                // A 2xx that will have no record: its client goes on now.
                shared.acks.settle(*id, Ack::Failed);
            }
            if let Emit::Discard { claim } = &e {
                let (claims, claim) = (claims.clone(), claim.clone());
                tokio::spawn(async move {
                    if let Err(e) = claims.delete(&claim).await {
                        tracing_like_error("claim-check delete failed", &e);
                    }
                });
                continue;
            }
            if let Some(r) = ToRecord::from_emit(e)
                && records.send(r).await.is_err()
            {
                return;
            }
        }
        shared
            .metrics
            .set("tpx_bridge_pending", join.pending() as u64);
    }
}

async fn with_spool<T: Send + 'static>(
    spool: &Arc<Mutex<Spool>>,
    f: impl FnOnce(&mut Spool) -> T + Send + 'static,
) -> T {
    let spool = Arc::clone(spool);
    let run = move || f(&mut spool.lock().unwrap_or_else(PoisonError::into_inner));
    match tokio::task::spawn_blocking(run).await {
        Ok(t) => t,
        Err(e) => std::panic::resume_unwind(e.into_panic()),
    }
}

/// The builder task: claim-checks large bodies and spools records in
/// batches, one fsync each. Runs until the join is gone.
pub async fn run_builder(
    mut records: mpsc::Receiver<ToRecord>,
    shared: Shared,
    inline_cap: usize,
    claims: ClaimStore,
) {
    while let Some(first) = records.recv().await {
        let mut todo = vec![first];
        while todo.len() < BATCH {
            match records.try_recv() {
                Ok(r) => todo.push(r),
                Err(_) => break,
            }
        }
        // Each record's stream, and whether it is bound for the main
        // topic: a stream waiting on a dead letter is answered `failed`.
        let waiting: Vec<(MirrorId, bool)> = todo
            .iter()
            .map(|r| (r.id, r.dead_letter.is_none()))
            .collect();
        let mut batch: Vec<Entry> = Vec::with_capacity(todo.len());
        for r in todo {
            loop {
                match build(r.clone(), shared.clock.wall(), inline_cap, &claims).await {
                    Ok(e) => break batch.push(e),
                    Err(e) => {
                        tracing_like_error("claim-check put failed", &e);
                        tokio::time::sleep(BACKOFF).await;
                    }
                }
            }
        }
        let (n, main) = (batch.len(), main_routes(&batch));
        let appended = with_spool(&shared.spool, move |s| s.append(&batch).map(|_| level(s))).await;
        let spooled = appended.is_ok();
        match appended {
            Ok(l) => {
                record_level(&shared, l);
                shared.appended.notify_one();
            }
            Err(SpoolError::Full) => {
                shared.room.full();
                lost_routes(&shared, "spool_full", n, &main);
            }
            Err(e) => {
                tracing_like_error("spool append failed", &e);
                lost_routes(&shared, "spool_error", n, &main);
            }
        }
        for (id, main) in waiting {
            let ack = if spooled && main {
                Ack::Spooled
            } else {
                Ack::Failed
            };
            shared.acks.settle(id, ack);
        }
    }
}

/// Errors go to stderr as one line: the bridge has no log framework yet,
/// and none of these messages carries a value from a record.
fn tracing_like_error(what: &str, e: &dyn std::fmt::Display) {
    eprintln!("tpx-bridge: {what}: {e}");
}

/// The spool's bytes on disk and records not yet acknowledged.
fn level(s: &Spool) -> (u64, u64) {
    (s.bytes(), s.unacked())
}

fn record_level(shared: &Shared, (bytes, unacked): (u64, u64)) {
    shared.room.set(bytes);
    shared.metrics.set("tpx_bridge_spooled_bytes", bytes);
    shared.metrics.set("tpx_bridge_unacked", unacked);
}

/// Records that will never reach Kafka: dropped as `reason`, and each one
/// bound for the main topic was a successful write, so it is a gap too.
fn lost(shared: &Shared, reason: &'static str, entries: &[Entry]) {
    lost_routes(shared, reason, entries.len(), &main_routes(entries));
}

/// The routes of the records bound for the main topic.
fn main_routes(entries: &[Entry]) -> Vec<&'static str> {
    entries
        .iter()
        .filter(|e| e.topic == Topic::Mutations)
        .map(|e| e.record.meta.route.as_str())
        .collect()
}

fn lost_routes(shared: &Shared, reason: &'static str, n: usize, main: &[&'static str]) {
    let m = &shared.metrics;
    m.add("tpx_bridge_dropped_total", &[("reason", reason)], n as u64);
    for route in main {
        if m.gap(route, shared.gap_alert_threshold) {
            tracing_like_error(
                "capture gap over the alert threshold",
                &"successful writes were not captured",
            );
        }
    }
}

fn count_ack(m: &Metrics, e: &Entry) {
    match (e.topic, e.record.meta.dead_letter) {
        (Topic::DeadLetter, Some(r)) => {
            m.inc("tpx_bridge_dead_letters_total", &[("reason", r.as_str())]);
        }
        _ => m.inc(
            "tpx_bridge_published_total",
            &[("route", e.record.meta.route.as_str())],
        ),
    }
}

/// One round of the sender: queue up to [`WINDOW`] records, wait for their
/// acks in order, move the watermark. Returns how many were acknowledged
/// and whether a failure asks for a pause.
pub async fn send_round<P: Producer + ?Sized>(producer: &P, shared: &Shared) -> (usize, bool) {
    let batch = match with_spool(&shared.spool, |s| s.unsent(WINDOW)).await {
        Ok(b) => b,
        Err(e) => {
            tracing_like_error("spool read failed", &e);
            return (0, true);
        }
    };
    let mut queued = Vec::with_capacity(batch.len());
    let mut retry_from = None;
    for (seq, e) in batch {
        match producer.enqueue(e.topic, &e.record) {
            Ok(ack) => queued.push((seq, e, ack)),
            // Settled with the acks below, in order.
            Err(r @ ProduceError::Rejected(_)) => {
                queued.push((seq, e, tpx_core::capture::Ack::ready(Err(r))));
            }
            Err(_) => {
                retry_from = Some(seq);
                break;
            }
        }
    }
    let mut acked = Vec::new();
    let mut failed = false;
    for (seq, e, ack) in queued {
        match ack.await {
            Ok(()) => {
                count_ack(&shared.metrics, &e);
                acked.push(seq);
            }
            Err(ProduceError::Rejected(why)) => {
                // Never sendable: release it rather than stall the log.
                tracing_like_error("record rejected by kafka", &why);
                lost(shared, "rejected", std::slice::from_ref(&e));
                acked.push(seq);
            }
            Err(err) => {
                tracing_like_error("delivery failed", &err);
                failed = true;
                retry_from = Some(retry_from.map_or(seq, |r: u64| r.min(seq)));
            }
        }
    }
    let n = acked.len();
    let done = with_spool(&shared.spool, move |s| {
        for seq in acked {
            s.ack(seq);
        }
        if let Some(seq) = retry_from {
            s.rewind(seq)?;
        }
        s.checkpoint().map(|()| level(s))
    })
    .await;
    match done {
        Ok(l) => record_level(shared, l),
        Err(e) => tracing_like_error("spool checkpoint failed", &e),
    }
    (n, failed || retry_from.is_some())
}

/// The sender task: runs forever, waking on appends.
pub async fn run_sender<P: Producer + ?Sized>(producer: Arc<P>, shared: Shared) {
    loop {
        let (n, pause) = send_round(producer.as_ref(), &shared).await;
        if pause {
            tokio::time::sleep(BACKOFF).await;
        } else if n == 0 {
            // A missed wake-up costs at most a second.
            let _ = tokio::time::timeout(Duration::from_secs(1), shared.appended.notified()).await;
        }
    }
}

#[cfg(test)]
#[path = "pipeline_tests.rs"]
mod tests;
