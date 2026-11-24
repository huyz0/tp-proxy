//! One selected record, from its captured body to its verdict: resolve a
//! claim check, reshape the body, send it under the target's identity.

use std::collections::BTreeMap;

use bytes::Bytes;
use tpx_core::LogicalNamespace;
use tpx_core::capture::CaptureRecord;

use crate::body::{BodyError, reshape};
use crate::claim::{ClaimError, Claims, resolve};
use crate::config::Job;
use crate::outcome::{ERROR_CAP, Failure, Skip, Verdict};
use crate::send::{Request, Sent, Transport, route_request, send_with_retry};

/// The upstream's error message, from turbopuffer's `{"error": "..."}`,
/// cut at a character boundary.
#[must_use]
pub fn error_message(body: &[u8]) -> String {
    let v: Option<serde_json::Value> = serde_json::from_slice(body).ok();
    let msg = v
        .as_ref()
        .and_then(|v| v.get("error"))
        .and_then(serde_json::Value::as_str)
        .unwrap_or_default();
    let mut end = msg.len().min(ERROR_CAP);
    while !msg.is_char_boundary(end) {
        end -= 1;
    }
    msg[..end].to_owned()
}

/// The `rows_*` counts of a write's reply.
#[must_use]
pub fn rows(body: &[u8]) -> BTreeMap<String, u64> {
    let v: Option<serde_json::Map<String, serde_json::Value>> = serde_json::from_slice(body).ok();
    v.into_iter()
        .flatten()
        .filter(|(k, _)| k.starts_with("rows_"))
        .filter_map(|(k, v)| v.as_u64().map(|n| (k, n)))
        .collect()
}

/// Replay `record` into `target`.
pub async fn apply<T: Transport>(
    job: &Job,
    transport: &T,
    claims: &dyn Claims,
    record: &CaptureRecord,
    target: &LogicalNamespace,
) -> Verdict {
    let m = &record.meta;
    let sources = job.copies.enabled.then_some(&job.copies.sources);
    if m.route == tpx_core::Route::AsyncCopy && sources.is_none() {
        return Verdict::Skipped(Skip::DependsOnSource);
    }
    let body = match &m.claim_check {
        None => Bytes::copy_from_slice(&record.value),
        Some(c) => match resolve(claims, c).await {
            Ok(b) => b,
            Err(ClaimError::Mismatch) => return Verdict::Failed(Failure::ClaimMismatch),
            Err(ClaimError::Unreadable(_)) => return Verdict::Failed(Failure::ClaimUnreadable),
        },
    };
    let shaped = match reshape(m.route, &body, sources) {
        Ok(s) => s,
        Err(BodyError::Invalid(_)) => return Verdict::Failed(Failure::InvalidBody),
        Err(BodyError::UnmappedSource(_)) => return Verdict::Failed(Failure::UnmappedSource),
    };
    if shaped.depends_on_source && sources.is_none() {
        return Verdict::Skipped(Skip::DependsOnSource);
    }
    let Some((method, path)) = route_request(m.route, target) else {
        return Verdict::Failed(Failure::Undecodable);
    };
    let req = Request {
        method,
        path,
        content_type: m.content_type.clone(),
        body: shaped.body.into(),
    };
    match send_with_retry(transport, &req, &job.retry).await {
        Sent::Answered { reply, attempts } if (200..300).contains(&reply.status) => {
            let rows = if shaped.conditional.is_empty() {
                BTreeMap::new()
            } else {
                rows(&reply.body)
            };
            Verdict::Applied {
                status: reply.status,
                attempts,
                conditional: shaped.conditional,
                rows,
            }
        }
        Sent::Answered { reply, .. } => Verdict::Failed(Failure::Rejected {
            status: reply.status,
            error: error_message(&reply.body),
        }),
        Sent::Exhausted { status, .. } => Verdict::Failed(Failure::RetriesExhausted { status }),
    }
}
