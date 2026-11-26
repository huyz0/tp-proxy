//! What happened to one record. No variant carries a key, a key name, a
//! context value or a body, so a verdict is always safe to log.

use tpx_core::{GrantDefect, Refusal};

/// Why a record was not sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Skip {
    /// Its request id was seen within the window.
    Duplicate,
    /// It copies or branches from another namespace and copies are off.
    DependsOnSource,
}

impl Skip {
    /// The report's `reason`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Duplicate => "duplicate",
            Self::DependsOnSource => "depends_on_source",
        }
    }
}

/// Why a record was not applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// A dead letter, or a record of a write turbopuffer refused.
    NotAppliable,
    /// The claim-checked object could not be read.
    ClaimUnreadable,
    /// The claim-checked object fails its SHA-256.
    ClaimMismatch,
    /// The body is not one JSON object, or the scanner refused it.
    InvalidBody,
    /// A copy source the copy map does not name.
    UnmappedSource,
    /// The resolver refused the record or one of its sources.
    Refused(Refusal),
    /// The resolver answered with a grant that cannot be used.
    InvalidGrant(GrantDefect),
    /// The resolver did not answer within the attempts allowed.
    ResolverUnavailable,
    /// The grant does not permit the route, or a copy or branch.
    NotPermitted,
    /// The grant's tenant is not the record's, or a source's tenant is not
    /// the target's.
    OtherTenant,
    /// A `secret_ref` with no readable key.
    NoCredential,
    /// No endpoint is configured for the grant's region.
    NoEndpoint,
    /// turbopuffer answered with a status that is not retried.
    Rejected {
        /// The status.
        status: u16,
        /// turbopuffer's `error` message, cut to [`ERROR_CAP`] bytes.
        error: String,
    },
    /// Every attempt was retried.
    RetriesExhausted {
        /// The last status, if any attempt got one.
        status: Option<u16>,
    },
}

/// The longest upstream error message kept.
pub const ERROR_CAP: usize = 256;

impl Failure {
    /// The report's `reason`.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::NotAppliable => "not_appliable",
            Self::ClaimUnreadable => "claim_check_unreadable",
            Self::ClaimMismatch => "claim_check_mismatch",
            Self::InvalidBody => "invalid_body",
            Self::UnmappedSource => "unmapped_source",
            Self::Refused(_) => "resolver_refused",
            Self::InvalidGrant(_) => "invalid_grant",
            Self::ResolverUnavailable => "resolver_unavailable",
            Self::NotPermitted => "not_permitted",
            Self::OtherTenant => "other_tenant",
            Self::NoCredential => "no_credential",
            Self::NoEndpoint => "no_endpoint",
            Self::Rejected { .. } => "rejected",
            Self::RetriesExhausted { .. } => "retries_exhausted",
        }
    }
}

/// The end of one record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// turbopuffer answered 2xx, or 404 to a namespace delete (already
    /// gone, as a repeat after a crash finds it).
    Applied {
        /// The status.
        status: u16,
        /// Sends made.
        attempts: u32,
        /// The conditional members it carried: applying it again may not
        /// have the same effect.
        conditional: Vec<&'static str>,
    },
    /// Not sent.
    Skipped(Skip),
    /// Not applied.
    Failed(Failure),
}

impl Verdict {
    /// The report's `verdict`: `applied`, `skipped` or `failed`.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Applied { .. } => "applied",
            Self::Skipped(_) => "skipped",
            Self::Failed(_) => "failed",
        }
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_reason_has_a_distinct_name() {
        let all = [
            Failure::NotAppliable,
            Failure::ClaimUnreadable,
            Failure::ClaimMismatch,
            Failure::InvalidBody,
            Failure::UnmappedSource,
            Failure::Refused(Refusal::NotFound),
            Failure::InvalidGrant(GrantDefect::MissingCredential),
            Failure::ResolverUnavailable,
            Failure::NotPermitted,
            Failure::OtherTenant,
            Failure::NoCredential,
            Failure::NoEndpoint,
            Failure::Rejected {
                status: 400,
                error: String::new(),
            },
            Failure::RetriesExhausted { status: None },
        ];
        let mut names: Vec<&str> = all.iter().map(Failure::as_str).collect();
        names.extend([Skip::Duplicate.as_str(), Skip::DependsOnSource.as_str()]);
        let n = names.len();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), n);
        let v = [
            Verdict::Applied {
                status: 200,
                attempts: 1,
                conditional: vec![],
            },
            Verdict::Skipped(Skip::Duplicate),
            Verdict::Failed(Failure::NoEndpoint),
        ];
        let names: Vec<&str> = v.iter().map(Verdict::as_str).collect();
        assert_eq!(names, ["applied", "skipped", "failed"]);
    }

    #[test]
    fn the_error_message_is_cut_on_a_character() {
        let long = format!(r#"{{"error":"{}"}}"#, "é".repeat(200));
        let m = error_message(long.as_bytes());
        assert!(m.len() <= ERROR_CAP && m.chars().all(|c| c == 'é'), "{m}");
        assert_eq!(error_message(br#"{"error":"bad"}"#), "bad");
        assert_eq!(error_message(b"not json"), "");
    }
}
