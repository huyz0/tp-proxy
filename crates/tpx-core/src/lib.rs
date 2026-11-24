//! Pure domain types, traits, errors, `SecretString` and `Clock`. No I/O.
//!
//! Every other crate speaks this vocabulary. Identifiers are validated once,
//! where they enter, and are valid by construction afterwards.

mod id;

pub use id::{
    IdKind, IdReason, InvalidId, ListPrefix, LogicalNamespace, NAMESPACE_MAX, OperationToken,
    PhysicalNamespace, REGION_MAX, Region, TENANT_MAX, TOKEN_MAX, TenantId, is_namespace_byte,
};
