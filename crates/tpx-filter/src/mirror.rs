//! Which bridge cluster a captured request is mirrored to.
//!
//! Envoy holds a mirror's body until the bridge reads it, and it applies
//! no buffer limit to a mirror: under a bridge slower than the writes,
//! every mirror in flight holds its whole body. The only bound Envoy has
//! is the number of mirrors in flight, a circuit breaker on the mirror's
//! cluster. One limit cannot fit both kinds of write: small writes arrive
//! fast and need many mirrors in flight, and large ones hold megabytes
//! each. So a large or unsized body goes to a second cluster with a tight
//! limit, and Envoy drops a mirror past it. The bridge counts the drop as a
//! gap (ADR 0011, P12.14).

use crate::RequestHeaders;

/// Set to `large` on a captured request that Envoy should mirror to the
/// bridge's large-body cluster.
pub const MIRROR_HEADER: &str = "x-tpx-mirror";

/// The body size, in bytes, past which a captured request is `large`. Below
/// it, the main cluster's 1,024 mirrors in flight hold at most 256 MiB.
pub const LARGE_MIRROR_BYTES: u64 = 256 << 10;

/// Whether the request's body is over [`LARGE_MIRROR_BYTES`], or of unknown
/// length (chunked, or a malformed `content-length`). A request whose
/// headers end it (`ended`), such as a namespace delete, has no body and is
/// never large.
pub(crate) fn is_large(headers: &RequestHeaders, ended: bool) -> bool {
    !ended
        && headers
            .get_str("content-length")
            .and_then(|n| n.trim().parse::<u64>().ok())
            .is_none_or(|n| n > LARGE_MIRROR_BYTES)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(len: Option<&str>) -> bool {
        let mut pairs: Vec<(&[u8], &[u8])> = vec![(b":path", b"/v2/namespaces/a")];
        if let Some(l) = len {
            pairs.push((b"content-length", l.as_bytes()));
        }
        is_large(&RequestHeaders::from_pairs(pairs), false)
    }

    #[test]
    fn a_body_over_the_limit_or_of_unknown_length_is_large() {
        assert!(!with(Some("0")));
        assert!(!with(Some("262144")));
        assert!(with(Some("262145")));
        assert!(with(None), "chunked");
        assert!(with(Some("12x")), "malformed");
        assert!(with(Some("99999999999999999999999")), "overflows u64");
    }

    #[test]
    fn a_request_its_headers_end_is_never_large() {
        let h =
            RequestHeaders::from_pairs(vec![(b":path".as_slice(), b"/v2/namespaces/a".as_slice())]);
        assert!(is_large(&h, false), "unsized, a body follows");
        assert!(!is_large(&h, true), "no body follows");
    }
}
