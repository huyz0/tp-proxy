//! Who the applier is to the resolver. A record holds no client header, so
//! the headers a resolve is given come from the caller: fixed ones (a
//! service token, say) and, optionally, the record's tenant under a header
//! the resolver reads.

use tpx_core::capture::RecordMeta;
use tpx_core::{Header, LogicalNamespace, SecretBytes};

/// Marks a resolve as coming from an applier, not a client.
pub const APPLY_HEADER: &str = "x-tpx-apply";

/// The headers a record's resolve is given, before the applier adds
/// `:method`, `:path`, `x-request-id` and [`APPLY_HEADER`].
pub trait Identity: Send + Sync {
    /// The headers for `meta`, applied to `target`.
    fn headers(&self, meta: &RecordMeta, target: &LogicalNamespace) -> Vec<Header>;
}

/// Fixed headers, and the record's tenant id under `tenant_header` when
/// set. Values are secrets: `Debug` shows names only.
#[derive(Debug, Clone, Default)]
pub struct HeaderIdentity {
    fixed: Vec<Header>,
    tenant_header: Option<Box<str>>,
}

impl HeaderIdentity {
    /// No headers yet.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a fixed header; its name is lowercased.
    #[must_use]
    pub fn with(mut self, name: &str, value: impl Into<Vec<u8>>) -> Self {
        self.fixed.push(Header {
            name: name.to_ascii_lowercase().into(),
            value: SecretBytes::new(value.into()),
        });
        self
    }

    /// Send the record's tenant id as `name`.
    #[must_use]
    pub fn tenant_as(mut self, name: &str) -> Self {
        self.tenant_header = Some(name.to_ascii_lowercase().into());
        self
    }
}

impl Identity for HeaderIdentity {
    fn headers(&self, meta: &RecordMeta, _: &LogicalNamespace) -> Vec<Header> {
        let mut out = self.fixed.clone();
        if let Some(name) = &self.tenant_header {
            out.push(Header {
                name: name.clone(),
                value: SecretBytes::from(meta.tenant.as_str().as_bytes()),
            });
        }
        out
    }
}
