//! What the caller asks the scanner to enforce and rewrite.

use tpx_core::{LogicalNamespaceRef, PhysicalNamespace};

/// Longest value the scanner buffers to rewrite, in bytes. A rewritten value
/// names one namespace, so anything near this is not a real request.
pub const REWRITE_VALUE_CAP: usize = 64 * 1024;

/// Longest top-level key, in raw bytes as sent. turbopuffer's keys are short
/// fixed names; the cap bounds what the scanner holds to compare them.
pub const KEY_CAP: usize = 1024;

/// The top-level keys a body may not carry and the ones whose values are
/// rewritten. Built once from config and shared by every stream.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Rules {
    forbid: Box<[Box<str>]>,
    rewrite: Box<[Box<str>]>,
}

impl Rules {
    /// Refuse any body with a top-level key in `forbid`; pass the value of a
    /// top-level key in `rewrite` to the [`SourceMap`]. Keys are compared after
    /// JSON unescaping, so `"encryption"` is `encryption`.
    #[must_use]
    pub fn new(forbid: &[&str], rewrite: &[&str]) -> Self {
        let own = |keys: &[&str]| keys.iter().map(|k| Box::<str>::from(*k)).collect();
        Self {
            forbid: own(forbid),
            rewrite: own(rewrite),
        }
    }

    /// The rules for turbopuffer's write routes: the proxy owns
    /// `encryption`, and copy and branch sources are mapped to the tenant.
    /// An async copy can also arrive as a write (`Prefer: respond-async`),
    /// so its spellings are covered too: `source_namespace` is mapped and
    /// `dest_encryption` and a top-level `source_api_key` are refused.
    #[must_use]
    pub fn turbopuffer_write() -> Self {
        Self::new(
            &["encryption", "dest_encryption", "source_api_key"],
            &[
                "copy_from_namespace",
                "branch_from_namespace",
                "source_namespace",
            ],
        )
    }

    /// The rules for async copy (`POST /v2/namespaces/{ns}/async`), whose
    /// body is a `CopyFromNamespaceRequest`: the source is the top-level
    /// `source_namespace`, and the destination's key is `dest_encryption`,
    /// which the proxy owns. A top-level `source_api_key` cannot be removed
    /// once its key has been forwarded, so it is refused instead. The write
    /// route's source keys are mapped here too, so no spelling of a source
    /// reaches upstream unmapped.
    #[must_use]
    pub fn turbopuffer_async_copy() -> Self {
        Self::new(
            &["dest_encryption", "encryption", "source_api_key"],
            &[
                "source_namespace",
                "copy_from_namespace",
                "branch_from_namespace",
            ],
        )
    }

    pub(crate) fn forbidden(&self, key: &str) -> Option<&str> {
        self.forbid.iter().map(AsRef::as_ref).find(|k| *k == key)
    }

    pub(crate) fn rewrites(&self, key: &str) -> bool {
        self.rewrite.iter().any(|k| k.as_ref() == key)
    }
}

/// Maps the logical source namespace a client names in a copy or branch to
/// the physical one, or refuses it.
pub trait SourceMap {
    /// The physical namespace for `logical`, named under top-level key `key`,
    /// or `None` when the tenant may not use it as a source.
    fn physical(
        &mut self,
        key: &str,
        logical: LogicalNamespaceRef<'_>,
    ) -> Option<PhysicalNamespace>;

    /// Asked after [`SourceMap::physical`] returned `None`: true when the
    /// answer is not known yet rather than a refusal. The scanner then
    /// suspends ([`crate::Output::suspended`]) and asks again when fed.
    fn pending(&self) -> bool {
        false
    }
}

impl<F> SourceMap for F
where
    F: FnMut(&str, LogicalNamespaceRef<'_>) -> Option<PhysicalNamespace>,
{
    fn physical(
        &mut self,
        key: &str,
        logical: LogicalNamespaceRef<'_>,
    ) -> Option<PhysicalNamespace> {
        self(key, logical)
    }
}

/// A [`SourceMap`] that refuses every source, for routes with no rewrite rules.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoSources;

impl SourceMap for NoSources {
    fn physical(&mut self, _: &str, _: LogicalNamespaceRef<'_>) -> Option<PhysicalNamespace> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn turbopuffer_rules_forbid_encryption_and_rewrite_sources() {
        let r = Rules::turbopuffer_write();
        assert_eq!(r.forbidden("encryption"), Some("encryption"));
        assert_eq!(r.forbidden("upsert_rows"), None);
        assert!(r.rewrites("copy_from_namespace"));
        assert!(r.rewrites("branch_from_namespace"));
        assert!(!r.rewrites("encryption"));
        let ns = LogicalNamespaceRef::parse("a").unwrap();
        assert_eq!(NoSources.physical("copy_from_namespace", ns), None);
    }

    #[test]
    fn async_copy_rules_own_the_destination_key_and_map_the_source() {
        let r = Rules::turbopuffer_async_copy();
        for k in ["dest_encryption", "encryption", "source_api_key"] {
            assert_eq!(r.forbidden(k), Some(k));
        }
        for k in [
            "source_namespace",
            "copy_from_namespace",
            "branch_from_namespace",
        ] {
            assert!(r.rewrites(k), "{k}");
        }
        assert_eq!(r.forbidden("source_region"), None);
    }
}
