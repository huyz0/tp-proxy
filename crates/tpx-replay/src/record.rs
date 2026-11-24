//! A record as the consumer hands it over, decoded and matched against the
//! job's selector.

use std::fmt;

use tpx_core::capture::{CaptureRecord, DecodeError, header};
use tpx_core::{LogicalNamespace, PhysicalNamespace};

use crate::config::Selector;

/// One record as Kafka delivered it.
#[derive(Clone, PartialEq, Eq)]
pub struct Polled {
    /// Its partition.
    pub partition: i32,
    /// Its offset in the partition.
    pub offset: i64,
    /// The key: the physical namespace.
    pub key: Vec<u8>,
    /// The headers, in order.
    pub headers: Vec<(String, Vec<u8>)>,
    /// The value.
    pub value: Vec<u8>,
}

impl fmt::Debug for Polled {
    // The value is tenant data: its length only.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Polled")
            .field("partition", &self.partition)
            .field("offset", &self.offset)
            .field("key", &String::from_utf8_lossy(&self.key))
            .field("value_len", &self.value.len())
            .finish_non_exhaustive()
    }
}

/// What the selector makes of a record.
#[derive(Debug)]
pub enum Selected {
    /// Not this job's.
    Ignored,
    /// This job's, to be sent to `target`.
    Chosen {
        /// The record.
        record: Box<CaptureRecord>,
        /// The target logical namespace.
        target: LogicalNamespace,
    },
    /// Possibly this job's, but not readable: a version this build does
    /// not know, or a broken record. It fails, so it is never skipped
    /// unseen.
    Undecodable(DecodeError),
    /// A dead letter or a non-2xx record: the job reads the wrong topic.
    NotReplayable,
}

fn raw<'a>(p: &'a Polled, name: &str) -> Option<&'a [u8]> {
    p.headers
        .iter()
        .rev()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.as_slice())
}

impl Selector {
    /// The target for a record of `tenant` in `logical`, stored as
    /// `physical`, if this job replays it.
    #[must_use]
    pub fn target(&self, tenant: &str, logical: &str, physical: &str) -> Option<&LogicalNamespace> {
        match self {
            Self::Logical {
                tenant: t,
                namespaces,
            } => {
                if t.as_str() != tenant {
                    return None;
                }
                namespaces
                    .iter()
                    .find(|(k, _)| k.as_str() == logical)
                    .map(|(_, v)| v)
            }
            Self::Physical { namespaces } => namespaces
                .iter()
                .find(|(k, _)| k.as_str() == physical)
                .map(|(_, v)| v),
        }
    }

    /// Whether an undecodable record may still be this job's: its key or
    /// tenant header, where readable, does not rule it out.
    fn may_own(&self, p: &Polled) -> bool {
        match self {
            Self::Physical { namespaces } => namespaces
                .keys()
                .any(|k: &PhysicalNamespace| k.as_str().as_bytes() == p.key.as_slice()),
            Self::Logical { tenant, .. } => {
                raw(p, header::TENANT_ID).is_none_or(|t| t == tenant.as_str().as_bytes())
            }
        }
    }

    /// Decode `p` and match it.
    #[must_use]
    pub fn select(&self, p: &Polled) -> Selected {
        let headers = p.headers.iter().map(|(k, v)| (k.as_str(), v.as_slice()));
        let record = match CaptureRecord::decode(&p.key, headers, p.value.clone()) {
            Ok(r) => r,
            Err(e) if self.may_own(p) => return Selected::Undecodable(e),
            Err(_) => return Selected::Ignored,
        };
        let m = &record.meta;
        let Some(target) = self
            .target(m.tenant.as_str(), m.logical.as_str(), m.physical.as_str())
            .cloned()
        else {
            return Selected::Ignored;
        };
        if m.dead_letter.is_some() || !m.status.is_some_and(|s| (200..300).contains(&s)) {
            return Selected::NotReplayable;
        }
        Selected::Chosen {
            record: Box::new(record),
            target,
        }
    }
}

#[cfg(test)]
#[path = "record_tests.rs"]
pub(crate) mod tests;
