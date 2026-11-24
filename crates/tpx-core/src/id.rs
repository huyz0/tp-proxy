//! Validated identifiers. Each is checked once at the boundary where it enters
//! (the path classifier, the resolver decode) and is valid by construction from
//! then on, so no later code re-checks or forgets to.

use std::borrow::Borrow;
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
                Self::validate(s)?;
                Ok(Self(s.into()))
            }

            /// Check `s` without taking ownership or allocating.
            ///
            /// # Errors
            ///
            /// [`InvalidId`] naming the rule the input broke.
            pub fn validate(s: &str) -> Result<(), InvalidId> {
                let check: fn(&str) -> Result<(), InvalidId> = $check;
                check(s)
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
                Self::validate(&s)?;
                Ok(Self(s.into_boxed_str()))
            }
        }

        /// Lets a map keyed by this type be searched with a `&str`, without
        /// allocating a key. `Hash` and `Eq` agree with `str`'s.
        impl Borrow<str> for $name {
            fn borrow(&self) -> &str {
                &self.0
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

/// A [`LogicalNamespace`] borrowed from the request path: validated, but not
/// copied. The classifier returns this so a cache hit allocates nothing;
/// [`LogicalNamespaceRef::to_owned`] makes the owned form when one is needed,
/// such as for a resolve.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LogicalNamespaceRef<'a>(&'a str);

impl<'a> LogicalNamespaceRef<'a> {
    /// Validate without copying.
    ///
    /// # Errors
    ///
    /// [`InvalidId`] naming the rule the input broke.
    pub fn parse(s: &'a str) -> Result<Self, InvalidId> {
        LogicalNamespace::validate(s)?;
        Ok(Self(s))
    }

    /// The validated text.
    #[must_use]
    pub fn as_str(&self) -> &'a str {
        self.0
    }

    /// The owned form. Allocates.
    #[must_use]
    pub fn to_owned(&self) -> LogicalNamespace {
        LogicalNamespace(self.0.into())
    }
}

impl LogicalNamespace {
    /// The borrowed form, for functions that take [`LogicalNamespaceRef`].
    #[must_use]
    pub fn borrowed(&self) -> LogicalNamespaceRef<'_> {
        LogicalNamespaceRef(&self.0)
    }
}

impl fmt::Debug for LogicalNamespaceRef<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "LogicalNamespace({:?})", self.0)
    }
}

impl fmt::Display for LogicalNamespaceRef<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.0)
    }
}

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
    ///
    /// Isolation also needs the resolver to keep tenants' prefixes from being
    /// prefixes of one another: with `acme` and `acme2`, `acme`'s list would
    /// include `acme2`'s namespaces. End every prefix with a delimiter no
    /// tenant id contains, such as `__` in `t_acme__`.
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
#[path = "id_tests.rs"]
mod tests;
