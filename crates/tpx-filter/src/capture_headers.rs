//! The headers a capture stream carries, and the length it is charged
//! (ADR 0031).

use crate::RequestHeaders;
use crate::actions::EnvoyActions;
use crate::capture::CAPTURE_HEADER;
use crate::filter::{CLUSTER_HEADER, LOGICAL_HEADER, PHYSICAL_HEADER, ROUTE_HEADER, TENANT_HEADER};

/// The request headers a capture stream carries, as the forwarded request
/// has them. Never a credential (ADR 0012).
const COPIED: [&str; 9] = [
    ":method",
    ":path",
    "content-type",
    "x-request-id",
    TENANT_HEADER,
    LOGICAL_HEADER,
    PHYSICAL_HEADER,
    CLUSTER_HEADER,
    ROUTE_HEADER,
];

pub(crate) fn copied(a: &impl EnvoyActions, cluster: &str) -> Vec<(&'static str, Vec<u8>)> {
    let forwarded = a.request_headers();
    let mut out: Vec<(&'static str, Vec<u8>)> = COPIED
        .iter()
        .filter_map(|n| forwarded.get(n).map(|v| (*n, v.to_vec())))
        .collect();
    out.push((":authority", cluster.as_bytes().to_vec()));
    out.push((CAPTURE_HEADER, b"1".to_vec()));
    out
}

pub(crate) fn content_length(h: &RequestHeaders) -> Option<u64> {
    h.get_str("content-length")?.trim().parse().ok()
}
