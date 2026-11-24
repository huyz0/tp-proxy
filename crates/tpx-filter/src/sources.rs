//! Mapping copy and branch sources through the tenant's grants (ADR 0009).

use tpx_core::{LogicalNamespaceRef, PhysicalNamespace};
use tpx_json::SourceMap;

/// The source map for one scanned request. Refuses every source for now:
/// mapping through the cache lands with P08.3.
#[derive(Debug, Default)]
pub(crate) struct Sources;

impl SourceMap for Sources {
    fn physical(&mut self, _: &str, _: LogicalNamespaceRef<'_>) -> Option<PhysicalNamespace> {
        None
    }
}
