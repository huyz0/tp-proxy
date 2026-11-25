//! The join of mirrors and outcomes (ADR 0011), sans-I/O.
//!
//! A mirror takes its place in its physical namespace's queue when its
//! headers arrive, so records leave in the order the writes started. Its
//! body and its outcome (from the access log) arrive in either order. A
//! record leaves only from the head of its queue:
//!
//! - body complete and a 2xx outcome: [`Emit::Publish`];
//! - body complete and any other outcome: [`Emit::Dropped`] (`status`);
//! - body complete and no outcome within the timeout: [`Emit::DeadLetter`]
//!   (`no_outcome`);
//! - two pending mirrors with one request id: both dead-letter
//!   (`duplicate_request_id`), since the outcome cannot be matched;
//! - the mirror broke off, or the pending table was full: dropped.
//!
//! An outcome with no mirror waits as an orphan for the timeout; if it was
//! 2xx and no mirror came, the write succeeded uncaptured: [`Emit::Gap`].

mod types;

use std::collections::{HashMap, VecDeque};

use tpx_core::capture::DeadLetterReason;
use tpx_core::{PhysicalNamespace, Route, Timestamp};

pub use types::{DropReason, Emit, Limits, MirrorHead, Outcome, Payload};

/// A pending mirror's handle, from [`Join::mirror_started`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MirrorId(u64);

impl MirrorId {
    /// A handle for tests of the receivers, which never reach a real join.
    #[cfg(test)]
    pub(crate) const fn for_test(n: u64) -> Self {
        Self(n)
    }
}

#[derive(Debug)]
struct Entry {
    head: MirrorHead,
    body: Option<Payload>,
    aborted: Option<DropReason>,
    status: Option<u16>,
    /// When the headers arrived: a body that never completes is given up
    /// [`STALL_FACTOR`] timeouts after.
    started_at: Timestamp,
    /// When the body completed: the outcome timeout starts then.
    complete_at: Option<Timestamp>,
    duplicate: bool,
}

#[derive(Debug)]
struct Orphan {
    status: u16,
    route: Option<Route>,
    since: Timestamp,
}

/// How many join timeouts a mirror's body may take to arrive before the
/// mirror is dropped as incomplete. The receiver tells the join when a
/// mirror breaks off; this bounds an entry whose handler vanished without
/// saying so, which would otherwise hold its namespace's queue for good.
pub const STALL_FACTOR: u32 = 12;

/// The pending table.
#[derive(Debug)]
pub struct Join {
    limits: Limits,
    next: u64,
    entries: HashMap<u64, Entry>,
    by_request: HashMap<String, Vec<u64>>,
    queues: HashMap<PhysicalNamespace, VecDeque<u64>>,
    orphans: HashMap<String, Orphan>,
    orphan_order: VecDeque<String>,
    bytes: usize,
    out: Vec<Emit>,
}

impl Join {
    /// An empty table.
    #[must_use]
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            next: 0,
            entries: HashMap::new(),
            by_request: HashMap::new(),
            queues: HashMap::new(),
            orphans: HashMap::new(),
            orphan_order: VecDeque::new(),
            bytes: 0,
            out: Vec::new(),
        }
    }

    /// Pending mirrors.
    #[must_use]
    pub fn pending(&self) -> usize {
        self.entries.len()
    }

    /// Body bytes held.
    #[must_use]
    pub fn pending_bytes(&self) -> usize {
        self.bytes
    }

    /// Take what has been decided since the last call.
    pub fn drain(&mut self) -> Vec<Emit> {
        std::mem::take(&mut self.out)
    }

    /// A mirror's headers arrived. `None` when the table is full: the
    /// mirror is dropped as `overflow` and its body should be discarded.
    pub fn mirror_started(&mut self, head: MirrorHead, now: Timestamp) -> Option<MirrorId> {
        if self.entries.len() >= self.limits.max_pending {
            self.out.push(Emit::Dropped {
                route: head.route,
                reason: DropReason::Overflow,
            });
            return None;
        }
        let id = self.next;
        self.next += 1;
        let status = self.orphans.remove(&head.request_id).map(|o| o.status);
        let same = self.by_request.entry(head.request_id.clone()).or_default();
        same.push(id);
        let duplicate = same.len() > 1;
        if duplicate {
            for other in same.clone() {
                if let Some(e) = self.entries.get_mut(&other) {
                    e.duplicate = true;
                }
            }
        }
        self.queues
            .entry(head.physical.clone())
            .or_default()
            .push_back(id);
        self.entries.insert(
            id,
            Entry {
                head,
                body: None,
                aborted: None,
                status,
                started_at: now,
                complete_at: None,
                duplicate,
            },
        );
        Some(MirrorId(id))
    }

    /// A mirror's whole body arrived.
    pub fn mirror_body(&mut self, id: MirrorId, body: impl Into<Payload>, now: Timestamp) {
        let body = body.into();
        let over = self.bytes.saturating_add(body.held()) > self.limits.max_pending_bytes;
        let Some(e) = self.entries.get_mut(&id.0) else {
            discard(&mut self.out, Some(body));
            return;
        };
        if over {
            e.aborted = Some(DropReason::Overflow);
            discard(&mut self.out, Some(body));
        } else {
            self.bytes += body.held();
            e.body = Some(body);
            e.complete_at = Some(now);
        }
        let ns = e.head.physical.clone();
        self.settle(&ns, now);
    }

    /// A mirror's body broke off (`MirrorIncomplete`) or was refused
    /// (`BodyTooLarge`).
    pub fn mirror_aborted(&mut self, id: MirrorId, reason: DropReason, now: Timestamp) {
        let Some(e) = self.entries.get_mut(&id.0) else {
            return;
        };
        e.aborted = Some(reason);
        let ns = e.head.physical.clone();
        self.settle(&ns, now);
    }

    /// An access log entry arrived.
    pub fn outcome(&mut self, o: Outcome, now: Timestamp) {
        let pending = self.by_request.get(&o.request_id).and_then(|ids| {
            ids.iter()
                .copied()
                .find(|i| self.entries.get(i).is_some_and(|e| e.status.is_none()))
        });
        if let Some(id) = pending {
            if let Some(e) = self.entries.get_mut(&id) {
                e.status = Some(o.status);
                let ns = e.head.physical.clone();
                self.settle(&ns, now);
            }
            return;
        }
        if self.orphans.len() >= self.limits.max_pending {
            self.evict_oldest_orphan();
        }
        self.orphan_order.push_back(o.request_id.clone());
        self.orphans.insert(
            o.request_id,
            Orphan {
                status: o.status,
                route: o.route,
                since: now,
            },
        );
    }

    /// Apply timeouts.
    pub fn tick(&mut self, now: Timestamp) {
        let due: Vec<PhysicalNamespace> = self
            .queues
            .iter()
            .filter(|(_, q)| {
                q.front().is_some_and(|id| {
                    self.entries
                        .get(id)
                        .is_some_and(|e| self.due(e, now) || self.stalled(e, now))
                })
            })
            .map(|(ns, _)| ns.clone())
            .collect();
        for ns in due {
            self.settle(&ns, now);
        }
        while let Some(rid) = self.orphan_order.front() {
            match self.orphans.get(rid) {
                Some(o) if now.saturating_since(o.since) < self.limits.timeout => break,
                Some(_) => self.evict_oldest_orphan(),
                None => {
                    self.orphan_order.pop_front();
                }
            }
        }
    }

    fn evict_oldest_orphan(&mut self) {
        while let Some(rid) = self.orphan_order.pop_front() {
            if let Some(o) = self.orphans.remove(&rid) {
                if (200..300).contains(&o.status) {
                    self.out.push(Emit::Gap { route: o.route });
                }
                return;
            }
        }
    }

    fn due(&self, e: &Entry, now: Timestamp) -> bool {
        e.complete_at
            .is_some_and(|t| now.saturating_since(t) >= self.limits.timeout)
    }

    fn stalled(&self, e: &Entry, now: Timestamp) -> bool {
        e.body.is_none()
            && e.aborted.is_none()
            && now.saturating_since(e.started_at)
                >= self.limits.timeout.saturating_mul(STALL_FACTOR)
    }

    /// Emit from the head of `ns`'s queue while the head is decided.
    fn settle(&mut self, ns: &PhysicalNamespace, now: Timestamp) {
        loop {
            let Some(&id) = self.queues.get(ns).and_then(VecDeque::front) else {
                self.queues.remove(ns);
                return;
            };
            let Some(e) = self.entries.get(&id) else {
                self.pop(ns, id);
                continue;
            };
            let aborted = e
                .aborted
                .or_else(|| self.stalled(e, now).then_some(DropReason::MirrorIncomplete));
            let emit = if let Some(reason) = aborted {
                // A write that succeeded and will have no record.
                if e.status.is_some_and(|s| (200..300).contains(&s)) {
                    self.out.push(Emit::Gap {
                        route: Some(e.head.route),
                    });
                }
                discard(&mut self.out, e.body.clone());
                Some(Emit::Dropped {
                    route: e.head.route,
                    reason,
                })
            } else if e.body.is_none() {
                None
            } else if e.duplicate {
                Some(Emit::DeadLetter {
                    head: e.head.clone(),
                    reason: DeadLetterReason::DuplicateRequestId,
                    body: e.body.clone().unwrap_or_default(),
                })
            } else if let Some(status) = e.status {
                Some(if (200..300).contains(&status) {
                    Emit::Publish {
                        head: e.head.clone(),
                        status,
                        body: e.body.clone().unwrap_or_default(),
                    }
                } else {
                    discard(&mut self.out, e.body.clone());
                    Emit::Dropped {
                        route: e.head.route,
                        reason: DropReason::Status,
                    }
                })
            } else if self.due(e, now) {
                Some(Emit::DeadLetter {
                    head: e.head.clone(),
                    reason: DeadLetterReason::NoOutcome,
                    body: e.body.clone().unwrap_or_default(),
                })
            } else {
                None
            };
            let Some(emit) = emit else { return };
            self.out.push(emit);
            self.pop(ns, id);
        }
    }

    fn pop(&mut self, ns: &PhysicalNamespace, id: u64) {
        if let Some(q) = self.queues.get_mut(ns) {
            q.pop_front();
        }
        if let Some(e) = self.entries.remove(&id) {
            self.bytes -= e.body.as_ref().map_or(0, Payload::held);
            if let Some(ids) = self.by_request.get_mut(&e.head.request_id) {
                ids.retain(|i| *i != id);
                if ids.is_empty() {
                    self.by_request.remove(&e.head.request_id);
                }
            }
        }
    }
}

/// A stored body that will have no record is deleted from the store.
fn discard(out: &mut Vec<Emit>, body: Option<Payload>) {
    if let Some(Payload::Stored(claim)) = body {
        out.push(Emit::Discard { claim });
    }
}

#[cfg(test)]
mod tests;
