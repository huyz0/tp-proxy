//! From a join decision to a spool entry: the capture record, with the body
//! inline or, over the inline cap, in the claim-check store.

use std::time::SystemTime;

use tpx_core::capture::{CaptureRecord, DeadLetterReason, RecordMeta, Topic};

use crate::claim::{ClaimError, ClaimStore};
use crate::join::{Emit, MirrorHead, MirrorId, Payload};
use crate::spool::Entry;

/// A join decision that becomes a record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToRecord {
    /// The stream whose ack waits for this record.
    pub id: MirrorId,
    /// The mirror's headers.
    pub head: MirrorHead,
    /// The outcome's status, if one arrived.
    pub status: Option<u16>,
    /// Set for a dead letter.
    pub dead_letter: Option<DeadLetterReason>,
    /// The body as forwarded, less the injected encryption member.
    pub body: Payload,
}

impl ToRecord {
    /// The record-bearing half of [`Emit`]; `None` for drops and gaps.
    #[must_use]
    pub fn from_emit(e: Emit) -> Option<Self> {
        match e {
            Emit::Publish {
                id,
                head,
                status,
                body,
            } => Some(Self {
                id,
                head,
                status: Some(status),
                dead_letter: None,
                body,
            }),
            Emit::DeadLetter {
                id,
                head,
                reason,
                body,
            } => Some(Self {
                id,
                head,
                status: None,
                dead_letter: Some(reason),
                body,
            }),
            Emit::Dropped { .. } | Emit::Gap { .. } | Emit::Discard { .. } => None,
        }
    }
}

/// Build the spool entry for `r` at `now`. A body the mirror streamed to
/// `claims` is referenced; an inline body over `inline_cap` bytes is
/// stored in `claims` first.
///
/// # Errors
///
/// The claim-check store failed; the caller retries.
pub async fn build(
    r: ToRecord,
    now: SystemTime,
    inline_cap: usize,
    claims: &ClaimStore,
) -> Result<Entry, ClaimError> {
    let h = r.head;
    let (value, claim_check) = match r.body {
        Payload::Stored(claim) => (Vec::new(), Some(claim)),
        Payload::Inline(body) if body.len() > inline_cap => {
            (Vec::new(), Some(claims.put(&h.physical, body).await?))
        }
        Payload::Inline(body) => (body.to_vec(), None),
    };
    let topic = if r.dead_letter.is_some() {
        Topic::DeadLetter
    } else {
        Topic::Mutations
    };
    Ok(Entry {
        topic,
        record: CaptureRecord {
            meta: RecordMeta {
                request_id: h.request_id,
                record_id: Some(r.id.record_id()),
                tenant: h.tenant,
                logical: h.logical,
                physical: h.physical,
                region: h.region,
                route: h.route,
                method: h.method,
                captured_at: now,
                status: r.status,
                content_type: h.content_type,
                claim_check,
                dead_letter: r.dead_letter,
            },
            value,
        },
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use bytes::Bytes;
    use std::time::{Duration, UNIX_EPOCH};

    use object_store::memory::InMemory;
    use sha2::{Digest as _, Sha256};
    use tpx_core::{LogicalNamespace, PhysicalNamespace, Region, Route, TenantId};

    use super::*;
    use crate::join::DropReason;

    fn head() -> MirrorHead {
        MirrorHead {
            request_id: "r1".into(),
            tenant: TenantId::parse("acme").unwrap(),
            logical: LogicalNamespace::parse("orders").unwrap(),
            physical: PhysicalNamespace::parse("t_acme__orders").unwrap(),
            region: Region::parse("b").unwrap(),
            route: Route::Write,
            method: "POST".into(),
            content_type: Some("application/json".into()),
        }
    }

    fn store() -> ClaimStore {
        ClaimStore::with_store(Arc::new(InMemory::new()), "s3://caps/".into(), "")
    }

    const NOW: SystemTime = UNIX_EPOCH;

    #[tokio::test]
    async fn a_small_body_is_inline_on_the_main_topic() {
        let e = Emit::Publish {
            id: crate::join::MirrorId::for_test(1),
            head: head(),
            status: 200,
            body: Bytes::from_static(b"{}").into(),
        };
        let r = ToRecord::from_emit(e).unwrap();
        let entry = build(r, NOW + Duration::from_secs(2), 8, &store())
            .await
            .unwrap();
        assert_eq!(entry.topic, Topic::Mutations);
        let m = &entry.record.meta;
        assert_eq!((m.status, m.claim_check.as_ref()), (Some(200), None));
        assert_eq!(m.captured_at, NOW + Duration::from_secs(2));
        assert_eq!(m.content_type.as_deref(), Some("application/json"));
        assert_eq!(entry.record.value, b"{}");
        assert_eq!(entry.record.key(), "t_acme__orders");
    }

    /// P09-AC6, tier 1: a body over the inline cap goes to the store, and
    /// the record carries its URL and SHA-256 with an empty value.
    #[tokio::test]
    async fn p09_ac6_a_body_over_the_cap_is_claim_checked() {
        let body = Bytes::from(vec![b'7'; 20 << 20]);
        let s = store();
        let r = ToRecord::from_emit(Emit::Publish {
            id: crate::join::MirrorId::for_test(1),
            head: head(),
            status: 200,
            body: body.clone().into(),
        })
        .unwrap();
        let entry = build(r, NOW, 8 << 20, &s).await.unwrap();
        assert!(entry.record.value.is_empty());
        let c = entry.record.meta.claim_check.unwrap();
        let want: [u8; 32] = Sha256::digest(&body).into();
        assert_eq!(c.sha256, want);
        let stored = s.get(&c.url).await.unwrap();
        assert_eq!(<[u8; 32]>::from(Sha256::digest(&stored)), c.sha256);
    }

    #[tokio::test]
    async fn a_dead_letter_goes_to_its_topic_with_its_reason() {
        let r = ToRecord::from_emit(Emit::DeadLetter {
            id: crate::join::MirrorId::for_test(1),
            head: head(),
            reason: DeadLetterReason::NoOutcome,
            body: Bytes::from_static(b"{}").into(),
        })
        .unwrap();
        let entry = build(r, NOW, 8, &store()).await.unwrap();
        assert_eq!(entry.topic, Topic::DeadLetter);
        assert_eq!(entry.record.meta.status, None);
        assert_eq!(
            entry.record.meta.dead_letter,
            Some(DeadLetterReason::NoOutcome)
        );
        assert_eq!(
            ToRecord::from_emit(Emit::Dropped {
                id: None,
                route: Route::Write,
                reason: DropReason::Status
            }),
            None
        );
        assert_eq!(ToRecord::from_emit(Emit::Gap { route: None }), None);
    }
}
