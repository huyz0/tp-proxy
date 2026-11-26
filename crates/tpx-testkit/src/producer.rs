//! [`InMemoryProducer`]: the fake of `tpx_core::capture::Producer` (ADR
//! 0027). It behaves like a broker that keeps order per key: a record is
//! delivered when its ack resolves, and a test can hold acks (a broker that
//! has not answered yet), lose what it holds (the bridge died first), or
//! fail enqueues and acks.

use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::oneshot;
use tpx_core::capture::{Ack, CaptureRecord, ProduceError, Producer, Topic};

/// A queued record and the sender that acknowledges it.
type Held = (
    Topic,
    CaptureRecord,
    oneshot::Sender<Result<(), ProduceError>>,
);

#[derive(Debug, Default)]
struct State {
    delivered: Vec<(Topic, CaptureRecord)>,
    held: Vec<Held>,
    holding: bool,
    fail_enqueues: usize,
    enqueue_error: Option<ProduceError>,
    ack_error: Option<ProduceError>,
    enqueued: usize,
}

/// An in-memory broker. Clones share it.
#[derive(Debug, Clone, Default)]
pub struct InMemoryProducer(Arc<Mutex<State>>);

impl InMemoryProducer {
    /// A broker that acknowledges every record at once.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Records delivered to `topic`, in delivery order.
    #[must_use]
    pub fn records(&self, topic: Topic) -> Vec<CaptureRecord> {
        self.state()
            .delivered
            .iter()
            .filter(|(t, _)| *t == topic)
            .map(|(_, r)| r.clone())
            .collect()
    }

    /// How many enqueue calls succeeded, delivered or not.
    #[must_use]
    pub fn enqueued(&self) -> usize {
        self.state().enqueued
    }

    /// Records queued but not acknowledged, while holding.
    #[must_use]
    pub fn held(&self) -> usize {
        self.state().held.len()
    }

    /// From now on, queue records without acknowledging them.
    pub fn hold(&self) {
        self.state().holding = true;
    }

    /// Acknowledge and deliver everything held, in order, and stop holding.
    pub fn release(&self) {
        let mut s = self.state();
        s.holding = false;
        for (t, r, tx) in std::mem::take(&mut s.held) {
            s.delivered.push((t, r));
            let _ = tx.send(Ok(()));
        }
    }

    /// Forget everything held, as a broker that never received it; the
    /// acks never resolve. Holding stays on.
    pub fn lose_held(&self) {
        // Dropping the senders would resolve the acks as an error; keep the
        // bridge's side waiting forever instead, as a dead connection does.
        let held = std::mem::take(&mut self.state().held);
        std::mem::forget(held);
    }

    /// Refuse the next `n` enqueues with `err`.
    pub fn fail_enqueues(&self, n: usize, err: ProduceError) {
        let mut s = self.state();
        s.fail_enqueues = n;
        s.enqueue_error = Some(err);
    }

    /// Resolve every later ack with `err` (and deliver nothing); `None`
    /// restores success.
    pub fn fail_acks(&self, err: Option<ProduceError>) {
        self.state().ack_error = err;
    }
}

impl Producer for InMemoryProducer {
    fn enqueue(&self, topic: Topic, record: &CaptureRecord) -> Result<Ack, ProduceError> {
        let mut s = self.state();
        if s.fail_enqueues > 0 {
            s.fail_enqueues -= 1;
            return Err(s.enqueue_error.clone().unwrap_or(ProduceError::Full));
        }
        s.enqueued += 1;
        if let Some(e) = s.ack_error.clone() {
            return Ok(Ack::ready(Err(e)));
        }
        if s.holding {
            let (tx, rx) = oneshot::channel();
            s.held.push((topic, record.clone(), tx));
            return Ok(Ack::new(async move {
                rx.await
                    .unwrap_or_else(|_| Err(ProduceError::Failed("broker gone".into())))
            }));
        }
        s.delivered.push((topic, record.clone()));
        Ok(Ack::ready(Ok(())))
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use tpx_core::capture::RecordMeta;
    use tpx_core::{LogicalNamespace, PhysicalNamespace, Region, Route, TenantId};

    use super::*;

    fn rec(id: &str) -> CaptureRecord {
        CaptureRecord {
            meta: RecordMeta {
                request_id: id.into(),
                record_id: None,
                tenant: TenantId::parse("acme").unwrap(),
                logical: LogicalNamespace::parse("orders").unwrap(),
                physical: PhysicalNamespace::parse("t_acme__orders").unwrap(),
                region: Region::parse("b").unwrap(),
                route: Route::Write,
                method: "POST".into(),
                captured_at: UNIX_EPOCH + Duration::from_secs(1),
                status: Some(200),
                content_type: None,
                claim_check: None,
                dead_letter: None,
            },
            value: b"{}".to_vec(),
        }
    }

    fn ids(p: &InMemoryProducer, t: Topic) -> Vec<String> {
        p.records(t)
            .into_iter()
            .map(|r| r.meta.request_id)
            .collect()
    }

    #[tokio::test]
    async fn delivers_at_once_per_topic_in_order() {
        let p = InMemoryProducer::new();
        p.enqueue(Topic::Mutations, &rec("a"))
            .unwrap()
            .await
            .unwrap();
        p.enqueue(Topic::DeadLetter, &rec("b"))
            .unwrap()
            .await
            .unwrap();
        p.enqueue(Topic::Mutations, &rec("c"))
            .unwrap()
            .await
            .unwrap();
        assert_eq!(ids(&p, Topic::Mutations), ["a", "c"]);
        assert_eq!(ids(&p, Topic::DeadLetter), ["b"]);
        assert_eq!(p.enqueued(), 3);
    }

    #[tokio::test(start_paused = true)]
    async fn held_acks_resolve_on_release_and_lost_ones_never_do() {
        let p = InMemoryProducer::new();
        p.hold();
        let a = p.enqueue(Topic::Mutations, &rec("a")).unwrap();
        assert_eq!(p.held(), 1);
        assert!(p.records(Topic::Mutations).is_empty());
        p.release();
        a.await.unwrap();
        assert_eq!(ids(&p, Topic::Mutations), ["a"]);

        p.hold();
        let b = p.enqueue(Topic::Mutations, &rec("b")).unwrap();
        p.lose_held();
        assert_eq!(p.held(), 0);
        let waited = tokio::time::timeout(Duration::from_millis(20), b).await;
        assert!(waited.is_err(), "a lost record's ack never resolves");
        assert_eq!(ids(&p, Topic::Mutations), ["a"]);
    }

    #[tokio::test]
    async fn enqueues_and_acks_fail_on_request() {
        let p = InMemoryProducer::new();
        p.fail_enqueues(2, ProduceError::Rejected("too big".into()));
        for _ in 0..2 {
            assert_eq!(
                p.enqueue(Topic::Mutations, &rec("a")).unwrap_err(),
                ProduceError::Rejected("too big".into())
            );
        }
        p.fail_acks(Some(ProduceError::Failed("down".into())));
        let e = p.enqueue(Topic::Mutations, &rec("b")).unwrap().await;
        assert_eq!(e, Err(ProduceError::Failed("down".into())));
        p.fail_acks(None);
        p.enqueue(Topic::Mutations, &rec("c"))
            .unwrap()
            .await
            .unwrap();
        assert_eq!(ids(&p, Topic::Mutations), ["c"]);
        assert_eq!(p.enqueued(), 2);
    }
}
