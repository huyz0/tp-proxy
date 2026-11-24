//! The capture route header (P09.6): Envoy mirrors a request to the bridge
//! when `x-tpx-route` is present, so only captured routes carry it.

use tpx_core::{Credential, Permissions};

use super::ROUTE_HEADER;
use super::tests::{fixed, query, rig_with, send, settings};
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
