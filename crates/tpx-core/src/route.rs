//! The routes the proxy serves, one per row of the route table in
//! `docs/product/architecture.md`. Anything else is a local 404.

use std::fmt;

/// A supported turbopuffer operation.
///
/// Deliberately exhaustive: adding a route must make every `match` on it in
/// the filter fail to compile until the new route is handled.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Route {
    /// `POST /v2/namespaces/{ns}`: upsert, patch, delete rows, copy, branch.
    Write,
    /// `POST /v2/namespaces/{ns}/async`.
    AsyncCopy,
    /// `POST /v2/namespaces/{ns}/query`.
    Query,
    /// `POST /v2/namespaces/{ns}/explain_query`.
    ExplainQuery,
    /// `DELETE /v2/namespaces/{ns}`.
    DeleteNamespace,
    /// `GET /v1/namespaces/{ns}/schema`.
    GetSchema,
    /// `POST /v1/namespaces/{ns}/schema`.
    UpdateSchema,
    /// `GET /v1/namespaces/{ns}/metadata` or `GET /v2/namespaces/{ns}/metadata`.
    GetMetadata,
    /// `PATCH /v1/namespaces/{ns}/metadata`.
    PatchMetadata,
    /// `GET /v1/namespaces/{ns}/hint_cache_warm`.
    HintCacheWarm,
    /// `POST /v1/namespaces/{ns}/_debug/recall`.
    Recall,
    /// `GET /v1/namespaces/{ns}/operations/{token}`.
    PollOperation,
    /// `GET /v1/namespaces`.
    List,
    /// A request outside the table that matched an operator's
    /// `pass_through` rule (ADR 0030): forwarded with its path unchanged,
    /// under the tenant's grant. Never a namespace path.
    PassThrough,
}

impl Route {
    /// Every route, in table order.
    pub const ALL: [Self; 14] = [
        Self::Write,
        Self::AsyncCopy,
        Self::Query,
        Self::ExplainQuery,
        Self::DeleteNamespace,
        Self::GetSchema,
        Self::UpdateSchema,
        Self::GetMetadata,
        Self::PatchMetadata,
        Self::HintCacheWarm,
        Self::Recall,
        Self::PollOperation,
        Self::List,
        Self::PassThrough,
    ];

    /// A stable `snake_case` name for headers, metrics and capture records.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Write => "write",
            Self::AsyncCopy => "async_copy",
            Self::Query => "query",
            Self::ExplainQuery => "explain_query",
            Self::DeleteNamespace => "delete_namespace",
            Self::GetSchema => "get_schema",
            Self::UpdateSchema => "update_schema",
            Self::GetMetadata => "get_metadata",
            Self::PatchMetadata => "patch_metadata",
            Self::HintCacheWarm => "hint_cache_warm",
            Self::Recall => "recall",
            Self::PollOperation => "poll_operation",
            Self::List => "list",
            Self::PassThrough => "pass_through",
        }
    }

    /// The route whose [`as_str`](Self::as_str) is `s`.
    #[must_use]
    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|r| r.as_str() == s)
    }

    /// True for every route but `List` and `PassThrough`, which name no
    /// namespace.
    #[must_use]
    pub const fn has_namespace(self) -> bool {
        !matches!(self, Self::List | Self::PassThrough)
    }

    /// Mutating routes, mirrored to the capture bridge.
    #[must_use]
    pub const fn is_captured(self) -> bool {
        matches!(
            self,
            Self::Write
                | Self::AsyncCopy
                | Self::DeleteNamespace
                | Self::UpdateSchema
                | Self::PatchMetadata
        )
    }

    /// Routes whose request body is fed through the scanner (P04, P08).
    #[must_use]
    pub const fn scans_body(self) -> bool {
        matches!(self, Self::Write | Self::AsyncCopy)
    }

    /// Routes whose response is buffered and mapped back to logical names.
    #[must_use]
    pub const fn maps_response(self) -> bool {
        matches!(self, Self::GetMetadata | Self::List)
    }
}

impl fmt::Display for Route {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_unique_and_stable() {
        let mut names: Vec<_> = Route::ALL.iter().map(|r| r.as_str()).collect();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), Route::ALL.len());
        assert_eq!(Route::PollOperation.to_string(), "poll_operation");
    }

    #[test]
    fn classes_match_the_route_table() {
        let captured: Vec<_> = Route::ALL.into_iter().filter(|r| r.is_captured()).collect();
        assert_eq!(
            captured,
            [
                Route::Write,
                Route::AsyncCopy,
                Route::DeleteNamespace,
                Route::UpdateSchema,
                Route::PatchMetadata
            ]
        );
        let scanned: Vec<_> = Route::ALL.into_iter().filter(|r| r.scans_body()).collect();
        assert_eq!(scanned, [Route::Write, Route::AsyncCopy]);
        let mapped: Vec<_> = Route::ALL
            .into_iter()
            .filter(|r| r.maps_response())
            .collect();
        assert_eq!(mapped, [Route::GetMetadata, Route::List]);
        assert!(!Route::List.has_namespace());
        assert!(!Route::PassThrough.has_namespace());
        assert!(!Route::PassThrough.is_captured());
        assert!(Route::ALL[..12].iter().all(|r| r.has_namespace()));
        assert!(!Route::ALL[12..].iter().any(|r| r.has_namespace()));
    }
}
