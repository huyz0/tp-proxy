//! What happened to each selected record, and to the run.

use std::collections::BTreeMap;

use tpx_core::Route;

/// Why a record was skipped.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Skip {
    /// Its request id was seen within the window.
    Duplicate,
    /// It copies or branches from another namespace, and the job did not
    /// opt in.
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

/// Why a record failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// Not readable as a v1 record.
    Undecodable,
    /// A dead letter, or a record whose write was refused upstream.
    NotReplayable,
    /// The claim-checked object could not be read.
    ClaimUnreadable,
    /// The claim-checked object fails its SHA-256.
    ClaimMismatch,
    /// The body is not one JSON object.
    InvalidBody,
    /// An opted-in copy names a source `copies.sources` does not map.
    UnmappedSource,
    /// The proxy answered with a status that is not retried.
    Rejected {
        /// The status.
        status: u16,
        /// The upstream's `error` message, cut to [`ERROR_CAP`] bytes.
        error: String,
    },
    /// Every attempt was retried.
    RetriesExhausted {
        /// The last status, if any.
        status: Option<u16>,
    },
}

/// The longest upstream error message reported.
pub const ERROR_CAP: usize = 256;

impl Failure {
    /// The report's `reason`.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::Undecodable => "undecodable",
            Self::NotReplayable => "not_replayable",
            Self::ClaimUnreadable => "claim_check_unreadable",
            Self::ClaimMismatch => "claim_check_mismatch",
            Self::InvalidBody => "invalid_body",
            Self::UnmappedSource => "unmapped_source",
            Self::Rejected { .. } => "rejected",
            Self::RetriesExhausted { .. } => "retries_exhausted",
        }
    }
}

/// The end of one record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// The proxy answered 2xx.
    Applied {
        /// The status.
        status: u16,
        /// Sends made.
        attempts: u32,
        /// The conditional members it carried.
        conditional: Vec<&'static str>,
        /// For a conditional record, the target's `rows_*` counts.
        rows: BTreeMap<String, u64>,
    },
    /// Not sent.
    Skipped(Skip),
    /// Not applied.
    Failed(Failure),
}

/// One selected record's outcome.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Outcome {
    /// Its partition.
    pub partition: i32,
    /// Its offset.
    pub offset: i64,
    /// Its request id, when it decoded.
    pub request_id: Option<String>,
    /// Its route, when it decoded.
    pub route: Option<Route>,
    /// Its physical namespace, when it decoded.
    pub source: Option<String>,
    /// The target logical namespace, when it was selected.
    pub target: Option<String>,
    /// What happened.
    pub verdict: Verdict,
}

/// Why the run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stopped {
    /// The stop position was reached.
    End,
    /// A record failed under `on_failure: stop`, or the source failed.
    Failure,
    /// SIGINT or SIGTERM.
    Signal,
}

impl Stopped {
    /// The summary's `stopped`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::End => "end",
            Self::Failure => "failure",
            Self::Signal => "signal",
        }
    }
}

/// The run's totals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Summary {
    /// Records the proxy answered 2xx.
    pub applied: u64,
    /// Records skipped.
    pub skipped: u64,
    /// Records failed.
    pub failed: u64,
    /// Records outside the selector.
    pub ignored: u64,
    /// Applied records that were conditional.
    pub conditional: u64,
    /// Records left between the committed offsets and the end.
    pub lag: u64,
    /// Writes in flight given up on [`crate::run::STOP_GRACE`] after a
    /// signal, left uncommitted for a restart to send again.
    pub abandoned: u64,
    /// Why it ended.
    pub stopped: Stopped,
    /// The source's error when it ended the run, or the final commit's
    /// when it failed.
    pub error: Option<String>,
}

impl Summary {
    /// Totals of nothing yet.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            applied: 0,
            skipped: 0,
            failed: 0,
            ignored: 0,
            conditional: 0,
            lag: 0,
            abandoned: 0,
            stopped: Stopped::End,
            error: None,
        }
    }

    /// Count `v`.
    pub fn count(&mut self, v: &Verdict) {
        match v {
            Verdict::Applied { conditional, .. } => {
                self.applied += 1;
                if !conditional.is_empty() {
                    self.conditional += 1;
                }
            }
            Verdict::Skipped(_) => self.skipped += 1,
            Verdict::Failed(_) => self.failed += 1,
        }
    }
}

impl Default for Summary {
    fn default() -> Self {
        Self::new()
    }
}
