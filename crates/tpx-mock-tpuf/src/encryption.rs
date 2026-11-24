//! Encryption semantics: the first write fixes a namespace's key and context,
//! and a later write that names a different one is refused.

use serde_json::{Map, Value, json};

use crate::error::ApiError;

/// A namespace's encryption.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Encryption {
    /// `{"mode":"default"}`: server-side encryption.
    #[default]
    Default,
    /// `{"mode":"customer-managed","key_name":...,"<context_field>":{...}?}`.
    Cmek {
        /// The KMS key ARN or resource name.
        key_name: String,
        /// The encryption context, string to string.
        context: Option<Map<String, Value>>,
    },
}

impl Encryption {
    /// Parse an `encryption` object whose context sits under `context_field`.
    ///
    /// # Errors
    ///
    /// An unknown mode, a missing key, or a context that is not an object of
    /// strings or uses a reserved `tpuf:` or `aws:` key.
    pub fn parse(v: &Value, context_field: &str) -> Result<Self, ApiError> {
        match v["mode"].as_str() {
            Some("default") => Ok(Self::Default),
            Some("customer-managed") => {
                let key_name = v["key_name"]
                    .as_str()
                    .filter(|k| !k.is_empty())
                    .ok_or_else(|| ApiError::bad_request("encryption.key_name is required"))?
                    .to_owned();
                let context = match v.get(context_field) {
                    None | Some(Value::Null) => None,
                    Some(c) => Some(context(c, context_field)?),
                };
                Ok(Self::Cmek { key_name, context })
            }
            _ => Err(ApiError::bad_request(
                "encryption.mode must be `default` or `customer-managed`",
            )),
        }
    }

    /// The object turbopuffer reports in metadata.
    #[must_use]
    pub fn to_value(&self, context_field: &str) -> Value {
        match self {
            Self::Default => json!({"mode": "default"}),
            Self::Cmek { key_name, context } => {
                let mut v = json!({"mode": "customer-managed", "key_name": key_name});
                if let Some(c) = context {
                    v[context_field] = Value::Object(c.clone());
                }
                v
            }
        }
    }
}

fn context(c: &Value, field: &str) -> Result<Map<String, Value>, ApiError> {
    let Value::Object(map) = c else {
        return Err(ApiError::bad_request(format!(
            "encryption.{field} must be an object"
        )));
    };
    for (k, v) in map {
        if !v.is_string() {
            return Err(ApiError::bad_request(format!(
                "encryption.{field}.{k} must be a string"
            )));
        }
        if k.starts_with("tpuf:") || k.starts_with("aws:") {
            return Err(ApiError::bad_request(format!(
                "encryption.{field} key {k:?} uses a reserved prefix"
            )));
        }
    }
    Ok(map.clone())
}

/// The encryption a write leaves the namespace with. A new namespace takes
/// what was requested, or the default. An existing one keeps its own; a
/// request that names a different mode, key or context is refused, and one
/// that names none is fine.
///
/// # Errors
///
/// 400 when `requested` differs from `existing`.
pub fn settle(
    existing: Option<&Encryption>,
    requested: Option<Encryption>,
) -> Result<Encryption, ApiError> {
    match (existing, requested) {
        (None, r) => Ok(r.unwrap_or_default()),
        (Some(e), None) => Ok(e.clone()),
        (Some(e), Some(r)) if *e == r => Ok(r),
        (Some(_), Some(_)) => Err(ApiError::bad_request(
            "encryption cannot change after the namespace is created",
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CTX: &str = "encryption_context";

    fn cmek(key: &str, ctx: Option<Value>) -> Value {
        let mut v = json!({"mode": "customer-managed", "key_name": key});
        if let Some(c) = ctx {
            v[CTX] = c;
        }
        v
    }

    #[test]
    fn parses_both_modes_and_round_trips() {
        assert_eq!(
            Encryption::parse(&json!({"mode": "default"}), CTX).unwrap(),
            Encryption::Default
        );
        for v in [cmek("k", None), cmek("k", Some(json!({"t": "acme"})))] {
            let e = Encryption::parse(&v, CTX).unwrap();
            assert_eq!(e.to_value(CTX), v);
        }
        let null_ctx = cmek("k", Some(Value::Null));
        assert_eq!(
            Encryption::parse(&null_ctx, CTX).unwrap(),
            Encryption::parse(&cmek("k", None), CTX).unwrap()
        );
    }

    #[test]
    fn the_context_field_name_is_configurable() {
        let v = json!({"mode": "customer-managed", "key_name": "k", "ctx": {"a": "b"}});
        let e = Encryption::parse(&v, "ctx").unwrap();
        assert_eq!(e.to_value("ctx"), v);
        let Encryption::Cmek { context, .. } = Encryption::parse(&v, CTX).unwrap() else {
            panic!("not cmek");
        };
        assert_eq!(
            context, None,
            "a field under another name is not the context"
        );
    }

    #[test]
    fn invalid_objects_are_refused() {
        for bad in [
            json!({"mode": "nope"}),
            json!({}),
            json!({"mode": "customer-managed"}),
            json!({"mode": "customer-managed", "key_name": ""}),
            cmek("k", Some(json!("s"))),
            cmek("k", Some(json!({"a": 1}))),
            cmek("k", Some(json!({"aws:x": "y"}))),
            cmek("k", Some(json!({"tpuf:x": "y"}))),
        ] {
            assert!(Encryption::parse(&bad, CTX).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_first_write_fixes_encryption() {
        let k = Encryption::parse(&cmek("k", Some(json!({"a": "b"}))), CTX).unwrap();
        let k2 = Encryption::parse(&cmek("k2", Some(json!({"a": "b"}))), CTX).unwrap();
        let c2 = Encryption::parse(&cmek("k", Some(json!({"a": "c"}))), CTX).unwrap();
        assert_eq!(settle(None, None).unwrap(), Encryption::Default);
        assert_eq!(settle(None, Some(k.clone())).unwrap(), k);
        assert_eq!(settle(Some(&k), None).unwrap(), k);
        assert_eq!(settle(Some(&k), Some(k.clone())).unwrap(), k);
        assert!(settle(Some(&k), Some(k2)).is_err());
        assert!(settle(Some(&k), Some(c2)).is_err());
        assert!(settle(Some(&Encryption::Default), Some(k)).is_err());
    }
}
