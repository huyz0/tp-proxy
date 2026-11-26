//! Tier 1 tests for ADR 0034: each caller and route class keeps its own
//! grant, refusals hold per route, invalidation drops every caller's grant.

use tpx_core::{LogicalNamespace, Route};

use super::tests::{answer, cache, ns, put, req};
use crate::Lookup;

fn upstream_of(l: &Lookup) -> Option<String> {
    match l {
        Lookup::Fresh(g) | Lookup::Stale { grant: g, .. } => {
            Some(format!("{:?}", g.grant().upstream))
        }
        Lookup::Refused(_) | Lookup::Miss => None,
    }
}

/// P14-AC1: two callers of one tenant whose resolver answers differ each
/// keep their own grant, whatever order they arrive in.
#[test]
fn p14_ac1_two_callers_of_one_tenant_keep_their_own_grant() {
    use tpx_core::{Credential, Permissions, TenantId};
    let (c, _) = cache(10_000);
    let reader = req("acme", Some("orders"));
    put(&c, &reader, |a| {
        a.grant.upstream = Credential::SecretRef("reader-key".into());
        a.grant.permissions = Permissions::default();
    });
    // Another caller (another key header value), same tenant and namespace.
    let admin = req("other", Some("orders"));
    put(&c, &admin, |a| {
        a.tenant = TenantId::parse("acme").unwrap();
        a.grant.upstream = Credential::SecretRef("admin-key".into());
        a.grant.permissions = Permissions::ALL;
    });
    let r = c.look(ns("orders"), &reader.headers);
    assert_eq!(
        upstream_of(&r).as_deref(),
        Some("SecretRef(\"reader-key\")")
    );
    let Lookup::Fresh(g) = r else { panic!() };
    assert!(!g.grant().permissions.allow_delete_namespace);
    let a = c.look(ns("orders"), &admin.headers);
    assert_eq!(upstream_of(&a).as_deref(), Some("SecretRef(\"admin-key\")"));
    assert_eq!(c.grants_len(), 2);
}

/// P14-AC2: an answer for one route class never serves another; within a
/// class it is shared.
#[test]
fn p14_ac2_a_read_answer_does_not_serve_a_mutation() {
    let (c, _) = cache(10_000);
    let r = req("acme", Some("orders"));
    put(&c, &r, |_| {});
    let lookup = |route| c.lookup(route, ns("orders"), &r.headers);
    assert!(matches!(lookup(Route::GetSchema), Lookup::Fresh(_)));
    assert!(matches!(lookup(Route::ExplainQuery), Lookup::Fresh(_)));
    for route in [
        Route::Write,
        Route::UpdateSchema,
        Route::DeleteNamespace,
        Route::PatchMetadata,
        Route::AsyncCopy,
        Route::Recall,
    ] {
        assert!(matches!(lookup(route), Lookup::Miss), "{route:?}");
    }
    let mut w = r.clone();
    w.route = Route::Write;
    put(&c, &w, |_| {});
    assert!(matches!(lookup(Route::DeleteNamespace), Lookup::Fresh(_)));
    // List and pass-through name no namespace but are classes apart.
    let list = req("acme", None);
    put(&c, &list, |_| {});
    assert!(matches!(
        c.lookup(Route::List, None, &list.headers),
        Lookup::Fresh(_)
    ));
    assert!(matches!(
        c.lookup(Route::PassThrough, None, &list.headers),
        Lookup::Miss
    ));
}

/// P14-AC3: a refusal on one route is remembered for that route alone.
#[test]
fn p14_ac3_a_refusal_holds_for_its_route_only() {
    let (c, _) = cache(10_000);
    let r = req("acme", Some("other"));
    put(&c, &r, |_| {});
    c.refuse(
        Route::DeleteNamespace,
        ns("orders"),
        &r.headers,
        tpx_core::Refusal::PermissionDenied,
    );
    assert!(matches!(
        c.lookup(Route::DeleteNamespace, ns("orders"), &r.headers),
        Lookup::Refused(_)
    ));
    assert!(matches!(
        c.lookup(Route::GetSchema, ns("orders"), &r.headers),
        Lookup::Miss
    ));
    assert!(matches!(
        c.lookup(Route::Write, ns("orders"), &r.headers),
        Lookup::Miss
    ));
}

/// P14-AC4: an invalidation drops every caller's grant for the namespace,
/// and an answer asked for before it is not stored.
#[test]
fn p14_ac4_invalidation_drops_every_callers_grant() {
    use tpx_core::TenantId;
    let (c, _) = cache(10_000);
    let a = req("acme", Some("orders"));
    put(&c, &a, |_| {});
    let b = req("other", Some("orders"));
    put(&c, &b, |x| x.tenant = TenantId::parse("acme").unwrap());
    let keep = req("acme", Some("kept"));
    put(&c, &keep, |_| {});
    let tenant = TenantId::parse("acme").unwrap();
    let orders = LogicalNamespace::parse("orders").unwrap();
    assert_eq!(c.invalidate(&tenant, Some(&orders)), 2);
    assert!(matches!(c.look(ns("orders"), &a.headers), Lookup::Miss));
    assert!(matches!(c.look(ns("orders"), &b.headers), Lookup::Miss));
    assert!(matches!(
        c.look(ns("kept"), &keep.headers),
        Lookup::Fresh(_)
    ));
    let before = c.epoch();
    let _ = c.invalidate(&tenant, None);
    c.insert_since(
        before,
        a.route,
        &a.headers,
        a.logical_namespace.clone(),
        answer(&a),
    );
    assert!(matches!(c.look(ns("orders"), &a.headers), Lookup::Miss));
}
