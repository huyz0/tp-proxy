//! The `Location` of an asynchronous operation (P17, H7 of the review).
//! turbopuffer answers a write, copy or recall sent with
//! `Prefer: respond-async` with `202` and a `Location` naming the
//! operation under the physical namespace. The client polls it through the
//! proxy, which classifies the namespace in the path as logical, so the
//! header must name the logical one.

use tpx_core::{LogicalNamespaceRef, PhysicalNamespace};

const SEGMENT: &str = "/namespaces/";

/// `location` with every `/namespaces/{physical}` segment naming
/// `physical` replaced by `logical`; `None` when it names none, so the
/// header goes on as it is. Works on a path or an absolute URL.
#[must_use]
pub fn map_location(
    location: &str,
    physical: &PhysicalNamespace,
    logical: LogicalNamespaceRef<'_>,
) -> Option<String> {
    let phys = physical.as_str();
    let mut out = String::with_capacity(location.len());
    let mut rest = location;
    let mut mapped = false;
    while let Some(at) = rest.find(SEGMENT) {
        let start = at + SEGMENT.len();
        let tail = &rest[start..];
        let end = tail.find(['/', '?', '#']).unwrap_or(tail.len());
        out.push_str(&rest[..start]);
        if &tail[..end] == phys {
            out.push_str(logical.as_str());
            mapped = true;
        } else {
            out.push_str(&tail[..end]);
        }
        rest = &tail[end..];
    }
    out.push_str(rest);
    mapped.then_some(out)
}

#[cfg(test)]
mod tests {
    use tpx_core::LogicalNamespace;

    use super::*;

    fn map(location: &str) -> Option<String> {
        let physical = PhysicalNamespace::parse("t_acme__orders").unwrap();
        let logical = LogicalNamespace::parse("orders").unwrap();
        map_location(location, &physical, logical.borrowed())
    }

    #[test]
    fn p17_ac2_the_physical_namespace_in_a_location_becomes_the_logical_one() {
        assert_eq!(
            map("/v1/namespaces/t_acme__orders/operations/tok").as_deref(),
            Some("/v1/namespaces/orders/operations/tok")
        );
        assert_eq!(
            map("https://tpuf.example/v2/namespaces/t_acme__orders?op=1").as_deref(),
            Some("https://tpuf.example/v2/namespaces/orders?op=1")
        );
        assert_eq!(
            map("/v1/namespaces/t_acme__orders#x").as_deref(),
            Some("/v1/namespaces/orders#x")
        );
    }

    #[test]
    fn a_location_naming_another_namespace_or_none_is_left_alone() {
        assert_eq!(map("/v1/namespaces/t_acme__orders2/operations/tok"), None);
        assert_eq!(map("/v1/namespaces/t_acme__ord/x"), None);
        assert_eq!(map("/v1/operations/tok"), None);
        assert_eq!(map(""), None);
    }
}
