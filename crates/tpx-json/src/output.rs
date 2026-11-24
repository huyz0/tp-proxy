//! What a chunk produces: the bytes to forward and the keys that ended.

use std::fmt;

/// A top-level key, reported once its value has ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TopLevelKey<'a> {
    /// The key, unescaped.
    pub name: &'a str,
    /// Where its value sits in the body as received.
    pub value: Span,
}

/// A byte range of the body as received, `start` inclusive, `end` exclusive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    /// Offset of the first byte.
    pub start: u64,
    /// Offset after the last byte.
    pub end: u64,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct KeyRecord {
    pub(crate) name: (usize, usize),
    pub(crate) value: Span,
}

/// What one chunk produced: the bytes to forward now, and the top-level keys
/// whose values ended in it.
pub struct Output<'a> {
    pub(crate) bytes: &'a [u8],
    pub(crate) unchanged: bool,
    pub(crate) names: &'a str,
    pub(crate) keys: &'a [KeyRecord],
    pub(crate) suspended: Option<usize>,
}

impl<'a> Output<'a> {
    /// The bytes to forward now. They may be shorter than the chunk, when a
    /// value being rewritten is held back, or longer, when it receives an
    /// insertion or a rewritten value.
    #[must_use]
    pub const fn bytes(&self) -> &'a [u8] {
        self.bytes
    }

    /// Whether [`Output::bytes`] is the chunk itself, so the caller can
    /// forward its own buffer without copying.
    #[must_use]
    pub const fn is_unchanged(&self) -> bool {
        self.unchanged
    }

    /// `Some(n)` when the scan suspended after the first `n` bytes of the
    /// chunk, holding a source the map could not answer yet: the rest of
    /// the chunk is unscanned and is fed again, after the answer is ready.
    #[must_use]
    pub const fn suspended(&self) -> Option<usize> {
        self.suspended
    }

    /// The top-level keys whose values ended in this chunk, in body order.
    pub fn keys(&self) -> impl Iterator<Item = TopLevelKey<'a>> + 'a {
        let names = self.names;
        self.keys.iter().map(move |k| TopLevelKey {
            name: names.get(k.name.0..k.name.1).unwrap_or_default(),
            value: k.value,
        })
    }
}

/// Shows lengths only: the bytes may hold the inserted encryption member.
impl fmt::Debug for Output<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Output")
            .field("len", &self.bytes.len())
            .field("unchanged", &self.unchanged)
            .field("keys", &self.keys.len())
            .field("suspended", &self.suspended)
            .finish()
    }
}
