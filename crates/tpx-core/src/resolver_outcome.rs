//! The resolver outcome label (P18, M13 of the review), beside the error
//! it names.

use crate::resolver::{Refusal, ResolveError, Unavailable};

impl ResolveError {
    /// The `outcome` label of `tpx_resolver_outcomes_total` (M13 of the
    /// review): the gRPC code by name, or `invalid_grant`. Bounded: the
    /// sixteen non-OK codes and two more.
    #[must_use]
    pub const fn outcome(&self) -> &'static str {
        match self {
            Self::Refused(Refusal::Unauthenticated) => "unauthenticated",
            Self::Refused(Refusal::PermissionDenied) => "permission_denied",
            Self::Refused(Refusal::NotFound) => "not_found",
            Self::Refused(Refusal::InvalidArgument) => "invalid_argument",
            Self::Unavailable(Unavailable::DeadlineExceeded) => "deadline_exceeded",
            Self::Unavailable(Unavailable::NotConnected) => "not_connected",
            Self::Unavailable(Unavailable::Status(code)) => grpc_code_name(*code),
            Self::InvalidGrant(_) => "invalid_grant",
        }
    }
}

/// A gRPC status code's name, as the outcome label: `unknown` (code 2)
/// also for a number outside the sixteen.
const fn grpc_code_name(code: i32) -> &'static str {
    match code {
        1 => "cancelled",
        3 => "invalid_argument",
        4 => "deadline_exceeded",
        5 => "not_found",
        6 => "already_exists",
        7 => "permission_denied",
        8 => "resource_exhausted",
        9 => "failed_precondition",
        10 => "aborted",
        11 => "out_of_range",
        12 => "unimplemented",
        13 => "internal",
        14 => "unavailable",
        15 => "data_loss",
        16 => "unauthenticated",
        _ => "unknown",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resolver::GrantDefect;

    /// P18-AC6: every resolve failure has a bounded outcome label, its
    /// gRPC code by name.
    #[test]
    fn p18_ac6_every_failure_has_a_bounded_outcome_label() {
        let cases = [
            (ResolveError::Refused(Refusal::NotFound), "not_found"),
            (
                ResolveError::Refused(Refusal::Unauthenticated),
                "unauthenticated",
            ),
            (
                ResolveError::Refused(Refusal::PermissionDenied),
                "permission_denied",
            ),
            (
                ResolveError::Refused(Refusal::InvalidArgument),
                "invalid_argument",
            ),
            (
                ResolveError::Unavailable(Unavailable::DeadlineExceeded),
                "deadline_exceeded",
            ),
            (
                ResolveError::Unavailable(Unavailable::NotConnected),
                "not_connected",
            ),
            (
                ResolveError::Unavailable(Unavailable::Status(14)),
                "unavailable",
            ),
            (
                ResolveError::Unavailable(Unavailable::Status(99)),
                "unknown",
            ),
            (
                ResolveError::InvalidGrant(GrantDefect::MissingCredential),
                "invalid_grant",
            ),
        ];
        for (e, label) in cases {
            assert_eq!(e.outcome(), label);
        }
        let names: std::collections::BTreeSet<_> = (0..=20)
            .map(|c| ResolveError::Unavailable(Unavailable::Status(c)).outcome())
            .collect();
        assert_eq!(names.len(), 16, "{names:?}");
    }
}
