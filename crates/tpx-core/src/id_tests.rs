//! Tests for `id.rs`, kept apart to hold both files under the size budget.

use super::*;
use proptest::prelude::*;

#[test]
fn namespace_rules() {
    assert!(LogicalNamespace::parse("orders").is_ok());
    assert!(LogicalNamespace::parse("a-b_c.d9").is_ok());
    assert!(LogicalNamespace::parse("...").is_ok());
    let reason = |s: &str| LogicalNamespace::parse(s).unwrap_err().reason;
    assert_eq!(reason(""), IdReason::Empty);
    assert_eq!(reason(&"a".repeat(129)), IdReason::TooLong);
    assert!(LogicalNamespace::parse(&"a".repeat(128)).is_ok());
    assert_eq!(reason("a/b"), IdReason::InvalidByte);
    assert_eq!(reason("a%2Fb"), IdReason::InvalidByte);
    assert_eq!(reason("é"), IdReason::InvalidByte);
    assert_eq!(reason("."), IdReason::DotSegment);
    assert_eq!(reason(".."), IdReason::DotSegment);
}

#[test]
fn each_kind_reports_itself() {
    assert_eq!(
        PhysicalNamespace::parse("").unwrap_err().kind,
        IdKind::PhysicalNamespace
    );
    assert_eq!(ListPrefix::parse("").unwrap_err().kind, IdKind::ListPrefix);
    assert_eq!(Region::parse("").unwrap_err().kind, IdKind::Region);
    assert_eq!(
        Region::parse(&"r".repeat(65)).unwrap_err().reason,
        IdReason::TooLong
    );
    assert_eq!(
        OperationToken::parse("a/b").unwrap_err().kind,
        IdKind::OperationToken
    );
    assert!(OperationToken::parse(&"t".repeat(256)).is_ok());
    assert_eq!(PhysicalNamespace::KIND, IdKind::PhysicalNamespace);
}

#[test]
fn tenant_rules() {
    assert!(TenantId::parse("acme").is_ok());
    assert!(TenantId::parse("user@example.com|42").is_ok());
    let reason = |s: &str| TenantId::parse(s).unwrap_err().reason;
    assert_eq!(reason(""), IdReason::Empty);
    assert_eq!(reason(&"t".repeat(257)), IdReason::TooLong);
    assert!(TenantId::parse(&"t".repeat(TENANT_MAX)).is_ok());
    assert_eq!(reason("a b"), IdReason::InvalidByte);
    assert_eq!(reason("a\r\nb"), IdReason::InvalidByte);
    assert_eq!(TenantId::KIND, IdKind::Tenant);
}

#[test]
fn errors_name_kind_and_reason_but_not_the_value() {
    let e = LogicalNamespace::parse("secret/value").unwrap_err();
    assert_eq!(
        e.to_string(),
        "invalid logical namespace: byte outside the allowed set"
    );
    for (r, s) in [
        (IdReason::Empty, "empty"),
        (IdReason::TooLong, "too long"),
        (IdReason::DotSegment, "`.` and `..` are not names"),
    ] {
        assert!(
            InvalidId {
                kind: IdKind::Region,
                reason: r
            }
            .to_string()
            .ends_with(s)
        );
    }
    for k in [
        IdKind::Tenant,
        IdKind::LogicalNamespace,
        IdKind::PhysicalNamespace,
        IdKind::ListPrefix,
        IdKind::Region,
        IdKind::OperationToken,
    ] {
        assert!(!k.as_str().is_empty());
    }
}

#[test]
fn borrowed_namespaces_validate_without_copying() {
    let path = String::from("orders");
    let r = LogicalNamespaceRef::parse(&path).unwrap();
    assert_eq!(r.as_str(), "orders");
    assert!(std::ptr::eq(r.as_str(), path.as_str()));
    assert_eq!(r.to_owned(), LogicalNamespace::parse("orders").unwrap());
    assert_eq!(r.to_owned().borrowed(), r);
    assert_eq!(format!("{r:?}"), "LogicalNamespace(\"orders\")");
    assert_eq!(r.to_string(), "orders");
    assert_eq!(
        LogicalNamespaceRef::parse("..").unwrap_err().reason,
        IdReason::DotSegment
    );
    assert!(OperationToken::validate("tok").is_ok());
}

#[test]
fn maps_keyed_by_an_identifier_look_up_by_str() {
    let mut m = std::collections::HashMap::new();
    m.insert(LogicalNamespace::parse("orders").unwrap(), 1);
    assert_eq!(m.get("orders"), Some(&1));
    let owned = LogicalNamespace::parse("x").unwrap();
    let b: &str = owned.borrow();
    assert_eq!(b, "x");
}

#[test]
fn formatting_and_conversions() {
    let ns = PhysicalNamespace::try_from("t_acme__orders".to_owned()).unwrap();
    assert_eq!(ns.as_str(), "t_acme__orders");
    assert_eq!(ns.as_ref(), "t_acme__orders");
    assert_eq!(ns.to_string(), "t_acme__orders");
    assert_eq!(format!("{ns:?}"), "PhysicalNamespace(\"t_acme__orders\")");
    assert!(PhysicalNamespace::try_from("..".to_owned()).is_err());
}

proptest! {
    #[test]
    fn valid_namespaces_parse_and_round_trip(s in "[A-Za-z0-9._-]{1,128}") {
        prop_assume!(s != "." && s != "..");
        let ns = LogicalNamespace::parse(&s).unwrap();
        prop_assert_eq!(ns.as_str(), s.as_str());
    }

    #[test]
    fn a_byte_outside_the_set_is_refused(
        head in "[A-Za-z0-9._-]{0,20}",
        bad in "[^A-Za-z0-9._-]",
        tail in "[A-Za-z0-9._-]{0,20}",
    ) {
        let s = format!("{head}{bad}{tail}");
        prop_assert!(LogicalNamespace::parse(&s).is_err());
        prop_assert!(PhysicalNamespace::parse(&s).is_err());
    }

    #[test]
    fn overlong_is_refused(s in "[a-z]{129,300}") {
        prop_assert_eq!(
            LogicalNamespace::parse(&s).unwrap_err().reason,
            IdReason::TooLong
        );
    }
}
