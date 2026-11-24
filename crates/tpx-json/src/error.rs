//! Why a body was refused. Each variant maps to one row of the error table in
//! `docs/product/architecture.md` through [`ScanError::code`]. No variant
//! carries body content beyond a top-level key name, so an error can be logged
//! without echoing a value, a namespace or a credential.

use tpx_core::ErrorCode;

/// A body the scanner refuses. Once a [`crate::Scanner`] returns one, every
/// later call returns the same error.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ScanError {
    /// The body is not a JSON object, or its structure is broken: an
    /// unterminated string, unbalanced brackets, a bad top-level key,
    /// separator, number or literal, bytes after the closing brace, or a body
    /// that ends early. String values are only delimited (ADR 0020).
    #[error("invalid body at byte {offset}: {reason}")]
    InvalidBody {
        /// Offset into the body of the byte that broke it.
        offset: u64,
        /// What was wrong, as a fixed phrase.
        reason: &'static str,
    },
    /// A top-level key the rules forbid, such as `encryption`. Bytes before
    /// it may already have been forwarded; the caller resets the upstream.
    #[error("top-level key `{key}` is managed by the proxy")]
    ForbiddenKey {
        /// The forbidden key, as the rules name it.
        key: Box<str>,
    },
    /// A value the rules rewrite was longer than [`crate::REWRITE_VALUE_CAP`].
    #[error("value of `{key}` is longer than {cap} bytes")]
    ValueTooLarge {
        /// The top-level key whose value was too long.
        key: Box<str>,
        /// The cap it exceeded, in bytes.
        cap: usize,
    },
    /// A copy or branch source that is not a valid namespace name, or that
    /// the [`crate::SourceMap`] refused.
    #[error("source in `{key}` is not permitted")]
    SourceNotPermitted {
        /// The top-level key that named the source.
        key: Box<str>,
    },
}

impl ScanError {
    /// The local reply this error becomes.
    ///
    /// The forbidden keys are the fields the proxy owns, and today that is
    /// only `encryption`, so [`ScanError::ForbiddenKey`] is
    /// `encryption_is_managed`.
    #[must_use]
    pub const fn code(&self) -> ErrorCode {
        match self {
            Self::InvalidBody { .. } | Self::ValueTooLarge { .. } => ErrorCode::InvalidBody,
            Self::ForbiddenKey { .. } => ErrorCode::EncryptionIsManaged,
            Self::SourceNotPermitted { .. } => ErrorCode::SourceNotPermitted,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_error_maps_to_a_row_of_the_error_table() {
        let cases = [
            (
                ScanError::InvalidBody {
                    offset: 3,
                    reason: "x",
                },
                ErrorCode::InvalidBody,
            ),
            (
                ScanError::ValueTooLarge {
                    key: "k".into(),
                    cap: 1,
                },
                ErrorCode::InvalidBody,
            ),
            (
                ScanError::ForbiddenKey {
                    key: "encryption".into(),
                },
                ErrorCode::EncryptionIsManaged,
            ),
            (
                ScanError::SourceNotPermitted { key: "k".into() },
                ErrorCode::SourceNotPermitted,
            ),
        ];
        for (err, code) in cases {
            assert_eq!(err.code(), code);
            assert!(!err.to_string().is_empty());
        }
    }
}
