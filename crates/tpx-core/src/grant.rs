//! What the resolver grants a tenant for one logical namespace.

use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use crate::{GrantDefect, ListPrefix, PhysicalNamespace, Region, Route, SecretString};

/// Where the proxy gets the turbopuffer credential for upstream requests.
#[derive(Debug, Clone)]
pub enum Credential {
    /// The name of a secret Envoy mounts. Preferred: the key never passes
    /// through the module.
    SecretRef(String),
    /// The key itself, held so it cannot be printed.
    ApiKey(SecretString),
}

/// Which cloud's KMS holds the tenant's key. `KMS_PROVIDER_UNSPECIFIED` in the
/// proto has no variant: it is refused at decode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum KmsProvider {
    /// AWS KMS; the key name is a key ARN.
    Aws,
    /// GCP Cloud KMS; the key name is a key resource id.
    Gcp,
}

/// The tenant's customer-managed key, injected into writes (ADR 0008).
///
/// `Debug` prints the provider and the context keys only: rule 7 of
/// `AGENTS.md` keeps CMEK keys out of logs.
#[derive(Clone, PartialEq, Eq)]
pub struct Kms {
    provider: KmsProvider,
    key_name: String,
    encryption_context: BTreeMap<String, String>,
}

/// A `Kms` with an empty key name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("kms key name is empty")]
pub struct EmptyKeyName;

impl Kms {
    /// A key with its encryption context. An empty context means the context
    /// field is omitted from the injected object.
    ///
    /// # Errors
    ///
    /// [`EmptyKeyName`] if `key_name` is empty.
    pub fn new(
        provider: KmsProvider,
        key_name: String,
        encryption_context: BTreeMap<String, String>,
    ) -> Result<Self, EmptyKeyName> {
        if key_name.is_empty() {
            return Err(EmptyKeyName);
        }
        Ok(Self {
            provider,
            key_name,
            encryption_context,
        })
    }

    /// The provider.
    #[must_use]
    pub fn provider(&self) -> KmsProvider {
        self.provider
    }

    /// The key ARN or resource id. Goes into the request body, never a log.
    #[must_use]
    pub fn key_name(&self) -> &str {
        &self.key_name
    }

    /// The encryption context, sorted by key.
    #[must_use]
    pub fn encryption_context(&self) -> &BTreeMap<String, String> {
        &self.encryption_context
    }
}

impl fmt::Debug for Kms {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Kms")
            .field("provider", &self.provider)
            .field("key_name", &crate::REDACTED)
            .field(
                "encryption_context_keys",
                &self.encryption_context.keys().collect::<Vec<_>>(),
            )
            .finish()
    }
}

/// Per-tenant switches for the routes that can be disabled. The zero value
/// permits none of them, so a resolver that sends nothing grants nothing.
#[allow(clippy::struct_excessive_bools)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct Permissions {
    /// `DELETE /v2/namespaces/{ns}`.
    pub allow_delete_namespace: bool,
    /// `PATCH /v1/namespaces/{ns}/metadata`.
    pub allow_patch_metadata: bool,
    /// Async copy, and `copy_from_namespace` or `branch_from_namespace` in a
    /// write body (checked by the scanner, P08).
    pub allow_copy_and_branch: bool,
    /// `POST /v1/namespaces/{ns}/_debug/recall`.
    pub allow_recall: bool,
    /// A request that matched an operator's `pass_through` rule (ADR 0030).
    pub allow_pass_through: bool,
}

impl Permissions {
    /// Every permission granted.
    pub const ALL: Self = Self {
        allow_delete_namespace: true,
        allow_patch_metadata: true,
        allow_copy_and_branch: true,
        allow_recall: true,
        allow_pass_through: true,
    };

    /// Whether `route` may proceed on its method and path alone. Routes no
    /// permission governs are always permitted.
    #[must_use]
    pub const fn permits(&self, route: Route) -> bool {
        match route {
            Route::DeleteNamespace => self.allow_delete_namespace,
            Route::PatchMetadata => self.allow_patch_metadata,
            Route::AsyncCopy => self.allow_copy_and_branch,
            Route::Recall => self.allow_recall,
            Route::PassThrough => self.allow_pass_through,
            Route::Write
            | Route::Query
            | Route::ExplainQuery
            | Route::GetSchema
            | Route::UpdateSchema
            | Route::GetMetadata
            | Route::HintCacheWarm
            | Route::PollOperation
            | Route::List => true,
        }
    }
}

/// The resolver's answer for one tenant and logical namespace.
#[derive(Debug, Clone)]
pub struct Grant {
    /// Where the logical namespace lives. `None` only in a grant for `List`.
    pub physical_namespace: Option<PhysicalNamespace>,
    /// The tenant's physical prefix, for `List`. `None` means the grant
    /// cannot serve `List`.
    pub list_prefix: Option<ListPrefix>,
    /// The region, which selects the Envoy cluster.
    pub region: Region,
    /// The upstream turbopuffer credential.
    pub upstream: Credential,
    /// The CMEK key; `None` injects no encryption fields.
    pub kms: Option<Kms>,
    /// Route switches.
    pub permissions: Permissions,
    /// How long the grant may be served fresh. The cache caps it (P06).
    pub ttl: Duration,
}

impl Grant {
    /// The physical namespace for a namespace route. Use this rather than the
    /// field, so a grant without one fails closed with `invalid_grant`.
    ///
    /// # Errors
    ///
    /// [`GrantDefect::MissingPhysicalNamespace`] if the grant has none, or
    /// `route` is `List`, which names no namespace.
    pub fn physical_for(&self, route: Route) -> Result<&PhysicalNamespace, GrantDefect> {
        match &self.physical_namespace {
            Some(p) if route.has_namespace() => Ok(p),
            _ => Err(GrantDefect::MissingPhysicalNamespace),
        }
    }

    /// The prefix that scopes `List`.
    ///
    /// # Errors
    ///
    /// [`GrantDefect::MissingListPrefix`] if the grant has none.
    pub fn list_prefix(&self) -> Result<&ListPrefix, GrantDefect> {
        self.list_prefix
            .as_ref()
            .ok_or(GrantDefect::MissingListPrefix)
    }

    /// Checks across fields that the types cannot hold, run once at decode
    /// (P05): when both are present, the physical namespace starts with the
    /// list prefix, so a tenant's own namespaces always appear in its list
    /// and the prefix really is the tenant's.
    ///
    /// # Errors
    ///
    /// [`GrantDefect::PhysicalOutsidePrefix`] if they disagree.
    pub fn validate(&self) -> Result<(), GrantDefect> {
        if let (Some(p), Some(prefix)) = (&self.physical_namespace, &self.list_prefix)
            && !p.as_str().starts_with(prefix.as_str())
        {
            return Err(GrantDefect::PhysicalOutsidePrefix);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zero_permissions_permit_only_ungoverned_routes() {
        let none = Permissions::default();
        let governed = [
            Route::DeleteNamespace,
            Route::PatchMetadata,
            Route::AsyncCopy,
            Route::Recall,
            Route::PassThrough,
        ];
        for r in Route::ALL {
            assert_eq!(none.permits(r), !governed.contains(&r), "{r}");
            assert!(Permissions::ALL.permits(r), "{r}");
        }
        let only_recall = Permissions {
            allow_recall: true,
            ..Permissions::default()
        };
        assert!(only_recall.permits(Route::Recall));
        assert!(!only_recall.permits(Route::DeleteNamespace));
    }

    #[test]
    fn kms_requires_a_key_and_hides_it_from_debug() {
        let ctx = BTreeMap::from([("tenant".to_owned(), "acme-secret-ctx".to_owned())]);
        let kms = Kms::new(KmsProvider::Aws, "arn:aws:kms:k1".to_owned(), ctx).unwrap();
        assert_eq!(kms.provider(), KmsProvider::Aws);
        assert_eq!(kms.key_name(), "arn:aws:kms:k1");
        assert_eq!(kms.encryption_context()["tenant"], "acme-secret-ctx");
        let dbg = format!("{kms:?}");
        assert!(!dbg.contains("arn:aws"), "{dbg}");
        assert!(!dbg.contains("acme-secret-ctx"), "{dbg}");
        assert!(dbg.contains("tenant") && dbg.contains("Aws"), "{dbg}");
        assert_eq!(
            Kms::new(KmsProvider::Gcp, String::new(), BTreeMap::new()),
            Err(EmptyKeyName)
        );
        assert_eq!(EmptyKeyName.to_string(), "kms key name is empty");
    }

    fn grant(physical: Option<&str>, prefix: Option<&str>) -> Grant {
        Grant {
            physical_namespace: physical.map(|p| PhysicalNamespace::parse(p).unwrap()),
            list_prefix: prefix.map(|p| ListPrefix::parse(p).unwrap()),
            region: Region::parse("local").unwrap(),
            upstream: Credential::SecretRef("k".to_owned()),
            kms: None,
            permissions: Permissions::default(),
            ttl: Duration::from_mins(1),
        }
    }

    #[test]
    fn accessors_fail_closed() {
        let g = grant(Some("t_acme__orders"), None);
        assert_eq!(
            g.physical_for(Route::Query).unwrap().as_str(),
            "t_acme__orders"
        );
        assert_eq!(
            g.physical_for(Route::List),
            Err(GrantDefect::MissingPhysicalNamespace)
        );
        assert_eq!(g.list_prefix(), Err(GrantDefect::MissingListPrefix));
        let l = grant(None, Some("t_acme__"));
        assert_eq!(
            l.physical_for(Route::Write),
            Err(GrantDefect::MissingPhysicalNamespace)
        );
        assert_eq!(l.list_prefix().unwrap().as_str(), "t_acme__");
    }

    #[test]
    fn physical_namespace_must_sit_under_the_list_prefix() {
        assert_eq!(
            grant(Some("t_acme__a"), Some("t_acme__")).validate(),
            Ok(())
        );
        assert_eq!(grant(Some("t_acme__a"), None).validate(), Ok(()));
        assert_eq!(grant(None, Some("t_acme__")).validate(), Ok(()));
        assert_eq!(
            grant(Some("t_other__a"), Some("t_acme__")).validate(),
            Err(GrantDefect::PhysicalOutsidePrefix)
        );
    }

    #[test]
    fn a_grant_with_an_api_key_does_not_print_it() {
        let g = Grant {
            physical_namespace: Some(PhysicalNamespace::parse("t_acme__orders").unwrap()),
            list_prefix: Some(ListPrefix::parse("t_acme__").unwrap()),
            region: Region::parse("gcp-us-central1").unwrap(),
            upstream: Credential::ApiKey(SecretString::new("tpuf_live_123".to_owned())),
            kms: None,
            permissions: Permissions::default(),
            ttl: Duration::from_mins(1),
        };
        let dbg = format!("{g:?}");
        assert!(!dbg.contains("tpuf_live_123"), "{dbg}");
        assert!(dbg.contains("t_acme__orders"), "{dbg}");
        let r = Credential::SecretRef("tpuf-prod".to_owned());
        assert!(format!("{r:?}").contains("tpuf-prod"));
    }
}
