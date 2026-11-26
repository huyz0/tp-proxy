//! The capture record (ADR 0027): what the bridge publishes to Kafka for
//! every successful mutation and what the replayer reads back. The record
//! is built only from typed fields, so no request header other than the
//! ones named here can reach it, and no credential can.

mod producer;
mod time;

#[cfg(test)]
mod tests;

use std::fmt;
use std::time::SystemTime;

pub use producer::{Ack, ProduceError, Producer, Topic};
pub use time::{parse_rfc3339_millis, rfc3339_millis};

use crate::{LogicalNamespace, PhysicalNamespace, Region, Route, TenantId};

/// The record format's version, the `tpx-version` header. Any change a v1
/// consumer cannot ignore increments it.
pub const VERSION: u32 = 1;

/// The header names, in the order [`CaptureRecord::headers`] writes them.
pub mod header {
    /// `1`.
    pub const VERSION: &str = "tpx-version";
    /// Envoy's request id, shared by the mirror and the access log entry.
    pub const REQUEST_ID: &str = "request-id";
    /// The tenant.
    pub const TENANT_ID: &str = "tenant-id";
    /// The namespace the client named.
    pub const LOGICAL_NS: &str = "logical-ns";
    /// The namespace turbopuffer applied the write to; equal to the key.
    pub const PHYSICAL_NS: &str = "physical-ns";
    /// The grant's region.
    pub const REGION: &str = "region";
    /// A captured [`Route`](crate::Route), by its `as_str` name.
    pub const ROUTE: &str = "route";
    /// The HTTP method.
    pub const METHOD: &str = "method";
    /// RFC 3339 UTC with milliseconds, from the bridge's clock.
    pub const CAPTURED_AT: &str = "captured-at";
    /// The bridge's id for the capture stream: one per write, where a
    /// request id may be shared by two (a client reusing one). Consumers
    /// deduplicate by it ([`super::RecordMeta::dedupe_key`]).
    pub const RECORD_ID: &str = "record-id";
    /// The response status Envoy logged.
    pub const STATUS: &str = "status";
    /// The forwarded request's content type, when it had one.
    pub const CONTENT_TYPE: &str = "content-type";
    /// The object URL of a body over the inline cap.
    pub const CLAIM_CHECK: &str = "claim-check";
    /// Lowercase hex SHA-256 of a claim-checked body.
    pub const BODY_SHA256: &str = "body-sha256";
    /// Why a record went to the dead-letter topic.
    pub const DEAD_LETTER_REASON: &str = "dead-letter-reason";
}

/// Why a mirrored write went to the dead-letter topic instead of the main
/// one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeadLetterReason {
    /// No outcome arrived before the join timeout: the write may or may not
    /// have been applied.
    NoOutcome,
    /// Another pending mirror had the same request id, so the outcome could
    /// not be matched to one of them.
    DuplicateRequestId,
}

impl DeadLetterReason {
    /// Every reason.
    pub const ALL: [Self; 2] = [Self::NoOutcome, Self::DuplicateRequestId];

    /// The header value and metric label.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoOutcome => "no_outcome",
            Self::DuplicateRequestId => "duplicate_request_id",
        }
    }

    /// The reason named `s`.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.as_str() == s)
    }
}

/// Where a body over the inline cap was stored instead of the record value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClaimCheck {
    /// `file://`, `s3://` or `gs://` URL of the object.
    pub url: String,
    /// SHA-256 of the body.
    pub sha256: [u8; 32],
}

/// Everything in a record but its value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordMeta {
    /// Envoy's request id.
    pub request_id: String,
    /// The capture stream's id, unique per write; `None` on a record from a
    /// bridge older than P16.
    pub record_id: Option<String>,
    /// The tenant.
    pub tenant: TenantId,
    /// The namespace the client named.
    pub logical: LogicalNamespace,
    /// The namespace turbopuffer applied the write to: the Kafka key.
    pub physical: PhysicalNamespace,
    /// The grant's region.
    pub region: Region,
    /// A route for which [`Route::is_captured`] holds.
    pub route: Route,
    /// The HTTP method.
    pub method: String,
    /// When the bridge built the record.
    pub captured_at: SystemTime,
    /// The response status; `None` only on a dead letter with no outcome.
    pub status: Option<u16>,
    /// The forwarded request's content type.
    pub content_type: Option<String>,
    /// Set when the body was stored as an object.
    pub claim_check: Option<ClaimCheck>,
    /// Set on the dead-letter topic only.
    pub dead_letter: Option<DeadLetterReason>,
}

/// One Kafka record.
#[derive(Clone, PartialEq, Eq)]
pub struct CaptureRecord {
    /// The headers and the key.
    pub meta: RecordMeta,
    /// The body as forwarded upstream, less the injected encryption member
    /// (ADR 0032), or empty with a claim check.
    pub value: Vec<u8>,
}

impl fmt::Debug for CaptureRecord {
    // Bodies are tenant data: show the length only.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CaptureRecord")
            .field("meta", &self.meta)
            .field("value_len", &self.value.len())
            .finish()
    }
}

/// Why a record could not be read back.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DecodeError {
    /// `tpx-version` is not one this build reads.
    #[error("unsupported tpx-version {0:?}")]
    Version(String),
    /// A required header is absent.
    #[error("missing header {0}")]
    Missing(&'static str),
    /// A header is present but not valid.
    #[error("invalid header {0}")]
    Invalid(&'static str),
    /// The key is not the `physical-ns` header.
    #[error("the key is not the physical namespace")]
    KeyMismatch,
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push(char::from(DIGITS[usize::from(b >> 4)]));
        s.push(char::from(DIGITS[usize::from(b & 0xf)]));
    }
    s
}

fn unhex(s: &str) -> Option<[u8; 32]> {
    let b = s.as_bytes();
    if b.len() != 64 {
        return None;
    }
    let digit = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        _ => None,
    };
    let mut out = [0u8; 32];
    for (i, pair) in b.chunks_exact(2).enumerate() {
        out[i] = (digit(pair[0])? << 4) | digit(pair[1])?;
    }
    Some(out)
}

impl RecordMeta {
    /// What a consumer deduplicates by: the record id, or the request id
    /// on a record that has none. Two writes that share a request id are
    /// two records with two record ids; a record delivered twice keeps its
    /// one.
    #[must_use]
    pub fn dedupe_key(&self) -> &str {
        self.record_id.as_deref().unwrap_or(&self.request_id)
    }
}

impl CaptureRecord {
    /// The Kafka key: the physical namespace, so one namespace's records
    /// share a partition and keep their order.
    #[must_use]
    pub fn key(&self) -> &str {
        self.meta.physical.as_str()
    }

    /// The Kafka headers, in the order of [`header`].
    #[must_use]
    pub fn headers(&self) -> Vec<(&'static str, String)> {
        let m = &self.meta;
        let mut h = vec![
            (header::VERSION, VERSION.to_string()),
            (header::REQUEST_ID, m.request_id.clone()),
            (header::TENANT_ID, m.tenant.as_str().to_owned()),
            (header::LOGICAL_NS, m.logical.as_str().to_owned()),
            (header::PHYSICAL_NS, m.physical.as_str().to_owned()),
            (header::REGION, m.region.as_str().to_owned()),
            (header::ROUTE, m.route.as_str().to_owned()),
            (header::METHOD, m.method.clone()),
            (header::CAPTURED_AT, rfc3339_millis(m.captured_at)),
        ];
        if let Some(id) = &m.record_id {
            h.push((header::RECORD_ID, id.clone()));
        }
        if let Some(s) = m.status {
            h.push((header::STATUS, s.to_string()));
        }
        if let Some(ct) = &m.content_type {
            h.push((header::CONTENT_TYPE, ct.clone()));
        }
        if let Some(c) = &m.claim_check {
            h.push((header::CLAIM_CHECK, c.url.clone()));
            h.push((header::BODY_SHA256, hex(&c.sha256)));
        }
        if let Some(r) = m.dead_letter {
            h.push((header::DEAD_LETTER_REASON, r.as_str().to_owned()));
        }
        h
    }

    /// Read a record back. Unknown headers are ignored; for a repeated
    /// header the last one counts, as Kafka clients usually read them.
    ///
    /// # Errors
    ///
    /// Another `tpx-version`, a missing or invalid header, or a key that is
    /// not the physical namespace.
    pub fn decode<'a>(
        key: &[u8],
        headers: impl IntoIterator<Item = (&'a str, &'a [u8])>,
        value: Vec<u8>,
    ) -> Result<Self, DecodeError> {
        let mut found: Vec<(&'static str, &'a str)> = Vec::new();
        for (name, v) in headers {
            // A header v1 does not know is ignored, whatever its bytes.
            if let Some(known) = static_name(name) {
                let v = std::str::from_utf8(v).map_err(|_| DecodeError::Invalid(known))?;
                found.push((known, v));
            }
        }
        Self::decode_known(key, &found, value)
    }

    /// The rest of [`Self::decode`], once the headers v1 knows are found:
    /// not generic, so it is compiled (and measured) once.
    fn decode_known(
        key: &[u8],
        found: &[(&'static str, &str)],
        value: Vec<u8>,
    ) -> Result<Self, DecodeError> {
        let get = |n: &'static str| found.iter().rev().find(|(k, _)| *k == n).map(|(_, v)| *v);
        let need = |n: &'static str| get(n).ok_or(DecodeError::Missing(n));
        let version = need(header::VERSION)?;
        if version != VERSION.to_string() {
            return Err(DecodeError::Version(version.to_owned()));
        }
        let parse = |n: &'static str| -> Result<&str, DecodeError> { need(n) };
        let invalid = |n: &'static str| move |_| DecodeError::Invalid(n);
        let physical = PhysicalNamespace::parse(parse(header::PHYSICAL_NS)?)
            .map_err(invalid(header::PHYSICAL_NS))?;
        if key != physical.as_str().as_bytes() {
            return Err(DecodeError::KeyMismatch);
        }
        let route = Route::parse(parse(header::ROUTE)?)
            .filter(|r| r.is_captured())
            .ok_or(DecodeError::Invalid(header::ROUTE))?;
        let status = get(header::STATUS)
            .map(|s| {
                s.parse::<u16>()
                    .map_err(|_| DecodeError::Invalid(header::STATUS))
            })
            .transpose()?;
        let dead_letter = get(header::DEAD_LETTER_REASON)
            .map(|s| {
                DeadLetterReason::parse(s).ok_or(DecodeError::Invalid(header::DEAD_LETTER_REASON))
            })
            .transpose()?;
        let claim_check = get(header::CLAIM_CHECK)
            .map(|url| claim(url, get(header::BODY_SHA256)))
            .transpose()?;
        if status.is_none() && dead_letter.is_none() {
            return Err(DecodeError::Missing(header::STATUS));
        }
        let meta = RecordMeta {
            request_id: nonempty(parse(header::REQUEST_ID)?, header::REQUEST_ID)?,
            record_id: get(header::RECORD_ID)
                .map(|s| nonempty(s, header::RECORD_ID))
                .transpose()?,
            tenant: TenantId::parse(parse(header::TENANT_ID)?)
                .map_err(invalid(header::TENANT_ID))?,
            logical: LogicalNamespace::parse(parse(header::LOGICAL_NS)?)
                .map_err(invalid(header::LOGICAL_NS))?,
            physical,
            region: Region::parse(parse(header::REGION)?).map_err(invalid(header::REGION))?,
            route,
            method: nonempty(parse(header::METHOD)?, header::METHOD)?,
            captured_at: parse_rfc3339_millis(parse(header::CAPTURED_AT)?)
                .ok_or(DecodeError::Invalid(header::CAPTURED_AT))?,
            status,
            content_type: get(header::CONTENT_TYPE).map(str::to_owned),
            claim_check,
            dead_letter,
        };
        Ok(Self { meta, value })
    }
}

fn claim(url: &str, sha: Option<&str>) -> Result<ClaimCheck, DecodeError> {
    let sha = sha.ok_or(DecodeError::Missing(header::BODY_SHA256))?;
    Ok(ClaimCheck {
        url: url.to_owned(),
        sha256: unhex(sha).ok_or(DecodeError::Invalid(header::BODY_SHA256))?,
    })
}

fn nonempty(s: &str, name: &'static str) -> Result<String, DecodeError> {
    if s.is_empty() {
        Err(DecodeError::Invalid(name))
    } else {
        Ok(s.to_owned())
    }
}

/// The `'static` spelling of a header name v1 knows, or `None` for one it
/// ignores.
fn static_name(name: &str) -> Option<&'static str> {
    use header::{
        BODY_SHA256, CAPTURED_AT, CLAIM_CHECK, CONTENT_TYPE, DEAD_LETTER_REASON, LOGICAL_NS,
        METHOD, PHYSICAL_NS, RECORD_ID, REGION, REQUEST_ID, ROUTE, STATUS, TENANT_ID, VERSION,
    };
    [
        VERSION,
        REQUEST_ID,
        TENANT_ID,
        LOGICAL_NS,
        PHYSICAL_NS,
        REGION,
        ROUTE,
        METHOD,
        CAPTURED_AT,
        RECORD_ID,
        STATUS,
        CONTENT_TYPE,
        CLAIM_CHECK,
        BODY_SHA256,
        DEAD_LETTER_REASON,
    ]
    .into_iter()
    .find(|n| *n == name)
}
