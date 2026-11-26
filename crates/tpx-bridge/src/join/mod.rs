//! The join of capture streams and their outcomes (ADR 0011, ADR 0031),
//! sans-I/O.
//!
//! A stream is entered when its headers arrive. Its body and its outcome
//! (the stream's `x-tpx-status` trailer, sent with the stream's
//! [`MirrorId`]) complete it, and it is decided then, on its own (P16, H4
//! of the review): a write never waits for another, so one slow write
//! cannot hold the responses of the others in its namespace. Writes that
//! follow one another keep their order, since each is spooled before its
//! client is answered; concurrent ones leave as they complete, which is
//! all the order turbopuffer gives them too. A stream is decided as:
//!
//! - body complete and a 2xx outcome: [`Emit::Publish`];
//! - body complete and any other outcome: [`Emit::Dropped`] (`status`);
//! - body complete and no outcome within the timeout: [`Emit::DeadLetter`]
//!   (`no_outcome`);
//! - the mirror broke off, or the pending table was full: dropped, and a
//!   gap ([`Emit::Gap`]) if its write had already succeeded.
//!
//! An outcome names its stream, so two streams with one request id (a
//! retry, or a client reusing an id) are two records (P16, M4 of the
//! review); the request id is only a record header for consumers.

mod types;

use std::collections::HashMap;

use tpx_core::Timestamp;
use tpx_core::capture::DeadLetterReason;

pub use types::{DropReason, Emit, Limits, MirrorHead, Outcome, Payload};

/// A pending mirror's handle, from [`Join::mirror_started`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MirrorId(u64);

impl MirrorId {
    /// The record's `record-id` header: unique per write, where a request
    /// id may be shared, so it is what consumers deduplicate by.
    #[must_use]
    pub fn record_id(self) -> String {
        format!("{:016x}", self.0)
    }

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
}

/// How many join timeouts a mirror's body may take to arrive before the
/// mirror is dropped as incomplete. The receiver tells the join when a
/// mirror breaks off; this bounds an entry whose handler vanished without
/// saying so, which would otherwise be held for good.
pub const STALL_FACTOR: u32 = 12;

/// The pending table.
#[derive(Debug)]
pub struct Join {
    limits: Limits,
    next: u64,
    entries: HashMap<u64, Entry>,
    bytes: usize,
    out: Vec<Emit>,
}

impl Join {
    /// An empty table, numbering its mirrors from 0.
    #[must_use]
    pub fn new(limits: Limits) -> Self {
        Self::numbered_from(limits, 0)
    }

    /// An empty table, numbering its mirrors from `first`. The bridge
    /// starts at a random number, so the record ids of two bridges, or of
    /// one before and after a restart, do not meet.
    #[must_use]
    pub fn numbered_from(limits: Limits, first: u64) -> Self {
        Self {
            limits,
            next: first,
            entries: HashMap::new(),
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
                id: None,
                route: head.route,
                reason: DropReason::Overflow,
            });
            return None;
        }
        let id = self.next;
        self.next = self.next.wrapping_add(1);
        self.entries.insert(
            id,
            Entry {
                head,
                body: None,
                aborted: None,
                status: None,
                started_at: now,
                complete_at: None,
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
        self.settle(id.0, now);
    }

    /// A mirror's body broke off (`MirrorIncomplete`) or was refused
    /// (`BodyTooLarge`).
    pub fn mirror_aborted(&mut self, id: MirrorId, reason: DropReason, now: Timestamp) {
        let Some(e) = self.entries.get_mut(&id.0) else {
            return;
        };
        e.aborted = Some(reason);
        self.settle(id.0, now);
    }

    /// A stream's outcome arrived. One for a stream already decided (it
    /// broke off, or timed out waiting) changes nothing.
    pub fn outcome(&mut self, o: Outcome, now: Timestamp) {
        let Some(e) = self.entries.get_mut(&o.id.0) else {
            return;
        };
        if e.status.is_none() {
            e.status = Some(o.status);
        }
        self.settle(o.id.0, now);
    }

    /// Apply timeouts.
    pub fn tick(&mut self, now: Timestamp) {
        let mut due: Vec<u64> = self
            .entries
            .iter()
            .filter(|(_, e)| self.due(e, now) || self.stalled(e, now))
            .map(|(id, _)| *id)
            .collect();
        due.sort_unstable();
        for id in due {
            self.settle(id, now);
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

    /// Emit stream `id`'s decision, if it is decided.
    fn settle(&mut self, id: u64, now: Timestamp) {
        let Some(e) = self.entries.get(&id) else {
            return;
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
            Emit::Dropped {
                id: Some(MirrorId(id)),
                route: e.head.route,
                reason,
            }
        } else if e.body.is_none() {
            return;
        } else if let Some(status) = e.status {
            if (200..300).contains(&status) {
                Emit::Publish {
                    id: MirrorId(id),
                    head: e.head.clone(),
                    status,
                    body: e.body.clone().unwrap_or_default(),
                }
            } else {
                discard(&mut self.out, e.body.clone());
                Emit::Dropped {
                    id: Some(MirrorId(id)),
                    route: e.head.route,
                    reason: DropReason::Status,
                }
            }
        } else if self.due(e, now) {
            Emit::DeadLetter {
                id: MirrorId(id),
                head: e.head.clone(),
                reason: DeadLetterReason::NoOutcome,
                body: e.body.clone().unwrap_or_default(),
            }
        } else {
            return;
        };
        self.out.push(emit);
        if let Some(e) = self.entries.remove(&id) {
            self.bytes -= e.body.as_ref().map_or(0, Payload::held);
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
