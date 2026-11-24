//! Pure domain types, traits, errors, `SecretString` and `Clock`. No I/O.
//!
//! Every other crate speaks this vocabulary. Identifiers are validated once,
//! where they enter, and are valid by construction afterwards.

mod clock;
mod id;
mod secret;

pub use clock::{Clock, FakeClock, SystemClock, Timestamp};

pub use id::{
    IdKind, IdReason, InvalidId, ListPrefix, LogicalNamespace, NAMESPACE_MAX, OperationToken,
    PhysicalNamespace, REGION_MAX, Region, TENANT_MAX, TOKEN_MAX, TenantId, is_namespace_byte,
};
pub use secret::{NotUtf8, REDACTED, SecretBytes, SecretString};
