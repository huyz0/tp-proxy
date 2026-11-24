//! Validated identifiers. Each is checked once at the boundary where it enters
//! (the path classifier, the resolver decode) and is valid by construction from
//! then on, so no later code re-checks or forgets to.

use std::fmt;

/// The longest namespace turbopuffer accepts, in bytes.
pub const NAMESPACE_MAX: usize = 128;

/// The longest tenant id, in bytes.
pub const TENANT_MAX: usize = 256;

/// The longest region name, in bytes. It becomes an Envoy cluster name.
pub const REGION_MAX: usize = 64;

/// The longest operation token, in bytes.
pub const TOKEN_MAX: usize = 256;

/// Which identifier failed to parse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdKind {
    /// [`TenantId`].
    Tenant,
    /// [`LogicalNamespace`].
    LogicalNamespace,
    /// [`PhysicalNamespace`].
    PhysicalNamespace,
    /// [`ListPrefix`].
    ListPrefix,
    /// [`Region`].
    Region,
    /// [`OperationToken`].
    OperationToken,
}

impl IdKind {
    /// A stable lowercase name, for error messages.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Tenant => "tenant id",
            Self::LogicalNamespace => "logical namespace",
            Self::PhysicalNamespace => "physical namespace",
            Self::ListPrefix => "list prefix",
            Self::Region => "region",
            Self::OperationToken => "operation token",
        }
    }
}

/// Why an identifier was refused. The value itself is never carried, so an
/// error can be logged without echoing client input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdReason {
    /// Zero bytes.
    Empty,
    /// Over the kind's maximum length.
    TooLong,
    /// A byte outside the kind's character set.
    InvalidByte,
    /// `.` or `..`, which mean a directory to anything that normalises paths.
    DotSegment,
}

/// An identifier failed validation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("invalid {}: {}", kind.as_str(), reason_str(*reason))]
pub struct InvalidId {
    /// Which identifier.
    pub kind: IdKind,
    /// Why.
    pub reason: IdReason,
}

const fn reason_str(r: IdReason) -> &'static str {
    match r {
        IdReason::Empty => "empty",
        IdReason::TooLong => "too long",
        IdReason::InvalidByte => "byte outside the allowed set",
        IdReason::DotSegment => "`.` and `..` are not names",
    }
}

/// `[A-Za-z0-9-_.]`, turbopuffer's namespace alphabet. Every byte in it is an
/// RFC 3986 unreserved character, so a name never needs percent-encoding.
#[must_use]
pub const fn is_namespace_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')
}

fn check_namespace_like(s: &str, kind: IdKind, max: usize) -> Result<(), InvalidId> {
    let err = |reason| Err(InvalidId { kind, reason });
    if s.is_empty() {
        return err(IdReason::Empty);
    }
    if s.len() > max {
        return err(IdReason::TooLong);
    }
    if !s.bytes().all(is_namespace_byte) {
        return err(IdReason::InvalidByte);
    }
    if s == "." || s == ".." {
        return err(IdReason::DotSegment);
    }
    Ok(())
}

macro_rules! identifier {
    ($(#[$doc:meta])* $name:ident, $kind:expr, $check:expr) => {
        $(#[$doc])*
        #[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub struct $name(Box<str>);

        impl $name {
            /// Validate and take ownership.
            ///
            /// # Errors
            ///
            /// [`InvalidId`] naming the rule the input broke.
            pub fn parse(s: &str) -> Result<Self, InvalidId> {
                let check: fn(&str) -> Result<(), InvalidId> = $check;
                check(s)?;
                Ok(Self(s.into()))
            }

            /// The validated text.
            #[must_use]
            pub fn as_str(&self) -> &str {
                &self.0
            }

            /// The kind this type validates as.
            pub const KIND: IdKind = $kind;
        }

        impl TryFrom<String> for $name {
            type Error = InvalidId;

            fn try_from(s: String) -> Result<Self, InvalidId> {
                let check: fn(&str) -> Result<(), InvalidId> = $check;
                check(&s)?;
                Ok(Self(s.into_boxed_str()))
            }
        }

        impl AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}({:?})", stringify!($name), &*self.0)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }
    };
}

identifier!(
    /// The namespace the client named in its path. Matches
    /// `[A-Za-z0-9-_.]{1,128}` and is neither `.` nor `..`.
    LogicalNamespace,
    IdKind::LogicalNamespace,
    |s| check_namespace_like(s, IdKind::LogicalNamespace, NAMESPACE_MAX)
);

identifier!(
    /// The namespace turbopuffer stores, chosen by the resolver. Same rules as
    /// [`LogicalNamespace`]; a resolver returning anything else is a resolver
    /// bug answered with `invalid_grant`.
    PhysicalNamespace,
    IdKind::PhysicalNamespace,
    |s| check_namespace_like(s, IdKind::PhysicalNamespace, NAMESPACE_MAX)
);

identifier!(
    /// The prefix every physical namespace of one tenant starts with, used to
    /// scope `List`. Never empty: an empty prefix would list every tenant.
    ListPrefix,
    IdKind::ListPrefix,
    |s| check_namespace_like(s, IdKind::ListPrefix, NAMESPACE_MAX)
);

identifier!(
    /// The turbopuffer region a grant routes to; it selects the Envoy cluster.
    /// Namespace alphabet, at most 64 bytes.
    Region,
    IdKind::Region,
    |s| check_namespace_like(s, IdKind::Region, REGION_MAX)
);

identifier!(
    /// An async operation token from `/v1/namespaces/{ns}/operations/{token}`.
    /// Namespace alphabet, at most 256 bytes.
    OperationToken,
    IdKind::OperationToken,
    |s| check_namespace_like(s, IdKind::OperationToken, TOKEN_MAX)
);

identifier!(
    /// The tenant, as the resolver names it. Visible ASCII (`!` to `~`), 1 to
    /// 256 bytes, so it is safe as a header value and a Kafka header.
    TenantId,
    IdKind::Tenant,
    check_tenant
);

fn check_tenant(s: &str) -> Result<(), InvalidId> {
    let err = |reason| {
        Err(InvalidId {
            kind: IdKind::Tenant,
            reason,
        })
    };
    if s.is_empty() {
        return err(IdReason::Empty);
    }
    if s.len() > TENANT_MAX {
        return err(IdReason::TooLong);
    }
    if !s.bytes().all(|b| b.is_ascii_graphic()) {
        return err(IdReason::InvalidByte);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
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
}
