//! The capture route header (P09.6): Envoy mirrors a request to the bridge
//! when `x-tpx-route` is present, so only captured routes carry it.

use tpx_core::{Credential, Permissions};

use super::ROUTE_HEADER;
use super::tests::{fixed, query, rig_with, send, settings};
use crate::actions::HeadersStatus;
use crate::fake::FakeActions;

#[tokio::test]
async fn only_captured_routes_carry_the_route_header() {
    let rig = rig_with(
        fixed(Permissions::ALL, true, Credential::SecretRef("k".into())),
        settings(),
    );
    let mut q = query("acme");
    send(&rig, &mut q).await;
    assert_eq!(q.header(ROUTE_HEADER), None, "a query is not mirrored");

    let mut d = FakeActions::request(
        "DELETE",
        "/v2/namespaces/orders",
        &[("x-tenant", "acme"), ("x-tpx-route", "spoofed")],
    );
    send(&rig, &mut d).await;
    assert_eq!(d.header(ROUTE_HEADER), Some("delete_namespace"));

    // A client's own copy never survives, captured route or not.
    let mut spoof = FakeActions::request(
        "POST",
        "/v2/namespaces/orders/query",
        &[("x-tenant", "acme"), ("x-tpx-route", "write")],
    );
    send(&rig, &mut spoof).await;
    assert_eq!(spoof.header(ROUTE_HEADER), None);
}

/// P12.14: a captured request over 256 KiB, or of unknown length, is
/// marked for the bridge's large-body cluster; a small one, one with no
/// body, a query, and a client's own copy of the header are not.
#[tokio::test]
async fn a_large_or_unsized_captured_body_is_marked_for_the_large_mirror() {
    use crate::MIRROR_HEADER;
    let rig = rig_with(
        fixed(Permissions::ALL, true, Credential::SecretRef("k".into())),
        settings(),
    );
    let request = |method: &str, path: &str, len: Option<&str>, extra: &[(&str, &str)]| {
        let mut h = vec![("x-tenant", "acme")];
        if let Some(l) = len {
            h.push(("content-length", l));
        }
        h.extend_from_slice(extra);
        FakeActions::request(method, path, &h)
    };
    for (len, want) in [
        (Some("1024"), None),
        (Some("262145"), Some("large")),
        (None, Some("large")),
    ] {
        let mut w = request("POST", "/v2/namespaces/orders", len, &[]);
        send(&rig, &mut w).await;
        assert_eq!(w.header(ROUTE_HEADER), Some("write"));
        assert_eq!(w.header(MIRROR_HEADER), want, "content-length {len:?}");
        // The length was read before the scanned route removed it.
        assert_eq!(w.header("content-length"), None);
    }
    let mut spoof = request(
        "POST",
        "/v2/namespaces/orders",
        Some("10"),
        &[("x-tpx-mirror", "large")],
    );
    send(&rig, &mut spoof).await;
    assert_eq!(
        spoof.header(MIRROR_HEADER),
        None,
        "a client's copy is removed"
    );
    let mut q = request(
        "POST",
        "/v2/namespaces/orders/query",
        None,
        &[("x-tpx-mirror", "large")],
    );
    send(&rig, &mut q).await;
    assert_eq!(q.header(MIRROR_HEADER), None, "a query is not mirrored");
}

/// P12.14: a captured request with no body, a namespace delete or an
/// unsized PATCH the headers end, stays on the main mirror cluster, in
/// order with the writes around it.
#[tokio::test]
async fn a_captured_request_with_no_body_is_never_large() {
    use crate::MIRROR_HEADER;
    let rig = rig_with(
        fixed(Permissions::ALL, true, Credential::SecretRef("k".into())),
        settings(),
    );
    for (method, path, route) in [
        ("DELETE", "/v2/namespaces/orders", "delete_namespace"),
        ("PATCH", "/v1/namespaces/orders/metadata", "patch_metadata"),
    ] {
        let mut a = FakeActions::request(method, path, &[("x-tenant", "acme")]);
        let mut f = rig.brain.filter();
        if f.on_request_headers(&mut a, true) == HeadersStatus::Stop && f.is_resolving() {
            rig.spawner.run().await;
            f.on_scheduled(&mut a);
        }
        assert_eq!(a.header(ROUTE_HEADER), Some(route), "{method} {path}");
        assert_eq!(a.header(MIRROR_HEADER), None, "{method} {path}");
    }
}
