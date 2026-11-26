//! Pure domain types, traits, errors, `SecretString` and `Clock`. No I/O.
//!
//! Every other crate speaks this vocabulary. Identifiers are validated once,
//! where they enter, and are valid by construction afterwards.

pub mod capture;
mod clock;
mod error;
mod grant;
mod id;
mod resolver;
mod resolver_outcome;
mod route;
mod secret;

pub use clock::{Clock, FakeClock, SystemClock, Timestamp};
pub use error::ErrorCode;
pub use grant::{Credential, EmptyKeyName, Grant, Kms, KmsProvider, Permissions};
pub use id::{
    IdKind, IdReason, InvalidId, ListPrefix, LogicalNamespace, LogicalNamespaceRef, NAMESPACE_MAX,
    OperationToken, PhysicalNamespace, REGION_MAX, Region, TENANT_MAX, TOKEN_MAX, TenantId,
    is_namespace_byte,
};
pub use resolver::{
    Fingerprint, GrantDefect, Header, KeyHeaders, KeyHeadersError, Refusal, ResolveError,
    ResolveRequest, Resolved, Resolver, Unavailable,
};
pub use route::Route;
pub use secret::{NotUtf8, REDACTED, SecretBytes, SecretString};
