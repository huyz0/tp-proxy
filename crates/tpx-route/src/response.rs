//! Map 2xx responses for `List` and `GetMetadata` back to the client's view.
//! Both are small and buffered by the filter; every other response passes
//! through untouched.

use std::borrow::Cow;

use memchr::memmem;
use serde_json::Value;
use tpx_core::{ListPrefix, LogicalNamespaceRef, PhysicalNamespace};

/// A response body the mapping does not recognise.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum MapError {
    /// Not JSON, or not the documented shape.
    #[error("upstream response body is not the documented shape")]
    InvalidBody,
}

/// Strip the tenant prefix from every namespace id in a list response and
/// drop every id outside it, so a client sees only its own namespaces under
/// their logical names.
///
/// Accepts the documented `{"namespaces":[{"id":..}], "next_cursor":..}` and
/// a bare array of `{"id":..}`. Other fields, including `next_cursor`, pass
/// through. An element without a string `id`, or whose id is exactly the
/// prefix, is dropped too.
///
/// # Errors
///
/// [`MapError::InvalidBody`] if `body` is neither shape.
pub fn map_list_response(body: &[u8], prefix: &ListPrefix) -> Result<Vec<u8>, MapError> {
    let mut doc: Value = serde_json::from_slice(body).map_err(|_| MapError::InvalidBody)?;
    let list = match &mut doc {
        Value::Array(a) => a,
        Value::Object(o) => match o.get_mut("namespaces") {
            Some(Value::Array(a)) => a,
            _ => return Err(MapError::InvalidBody),
        },
        _ => return Err(MapError::InvalidBody),
    };
    let p = prefix.as_str();
    list.retain_mut(|entry| {
        let Some(Value::String(id)) = entry.get_mut("id") else {
            return false;
        };
        match id.strip_prefix(p) {
            Some(rest) if !rest.is_empty() => {
                *id = rest.to_owned();
                true
            }
            _ => false,
        }
    });
    serde_json::to_vec(&doc).map_err(|_| MapError::InvalidBody)
}

/// Keys whose string values name a namespace: `parent` only inside
/// `branching`, where turbopuffer names the namespace this one was
/// branched from (M9 of the review).
fn names_a_namespace(key: &str, in_branching: bool) -> bool {
    key == "id"
        || key == "namespace"
        || key.ends_with("_namespace")
        || (in_branching && key == "parent")
}

struct Names<'a> {
    physical: &'a str,
    logical: &'a str,
    prefix: Option<&'a str>,
}

impl Names<'_> {
    /// The client's name for `value`, if it is one of the tenant's.
    fn map(&self, value: &str) -> Option<String> {
        if value == self.physical {
            return Some(self.logical.to_owned());
        }
        let rest = value.strip_prefix(self.prefix?)?;
        (!rest.is_empty()).then(|| rest.to_owned())
    }

    /// Rewrite namespace-valued strings anywhere in `v`; true if any changed.
    fn walk(&self, v: &mut Value, in_branching: bool) -> bool {
        let mut changed = false;
        match v {
            Value::Object(o) => {
                for (k, child) in o.iter_mut() {
                    if let Value::String(s) = child
                        && names_a_namespace(k, in_branching)
                        && let Some(mapped) = self.map(s)
                    {
                        *s = mapped;
                        changed = true;
                    } else {
                        changed |= self.walk(child, k == "branching");
                    }
                }
            }
            Value::Array(a) => {
                for child in a {
                    changed |= self.walk(child, false);
                }
            }
            _ => {}
        }
        changed
    }
}

/// Map namespace names in a metadata response back to logical names.
///
/// turbopuffer's documented metadata carries no namespace name, so the
/// common case is one substring search and the body returned borrowed. Only
/// a body that mentions the physical name or the tenant prefix is parsed;
/// then string values under `id`, `namespace` and `*_namespace` keys are
/// mapped (the physical name to the logical one, other names to their part
/// after the prefix), and the original bytes are kept if nothing changed.
///
/// # Errors
///
/// [`MapError::InvalidBody`] if the body must be parsed and is not JSON.
pub fn map_metadata_response<'b>(
    body: &'b [u8],
    physical: &PhysicalNamespace,
    logical: LogicalNamespaceRef<'_>,
    prefix: Option<&ListPrefix>,
) -> Result<Cow<'b, [u8]>, MapError> {
    let mentions = |needle: &str| memmem::find(body, needle.as_bytes()).is_some();
    if !mentions(physical.as_str()) && !prefix.is_some_and(|p| mentions(p.as_str())) {
        return Ok(Cow::Borrowed(body));
    }
    let mut doc: Value = serde_json::from_slice(body).map_err(|_| MapError::InvalidBody)?;
    let names = Names {
        physical: physical.as_str(),
        logical: logical.as_str(),
        prefix: prefix.map(ListPrefix::as_str),
    };
    if !names.walk(&mut doc, false) {
        return Ok(Cow::Borrowed(body));
    }
    serde_json::to_vec(&doc)
        .map(Cow::Owned)
        .map_err(|_| MapError::InvalidBody)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use serde_json::json;

    fn prefix() -> ListPrefix {
        ListPrefix::parse("t_acme__").unwrap()
    }

    fn ids(body: &[u8]) -> Vec<String> {
        let v: Value = serde_json::from_slice(body).unwrap();
        let list = v
            .get("namespaces")
            .unwrap_or(&v)
            .as_array()
            .unwrap()
            .clone();
        list.iter()
            .map(|e| e["id"].as_str().unwrap().to_owned())
            .collect()
    }

    #[test]
    fn p03_ac5_list_drops_foreign_ids_and_strips_the_prefix() {
        let body = br#"{"namespaces":[{"id":"t_acme__a"},{"id":"t_other__b"}],"next_cursor":"c1"}"#;
        let out = map_list_response(body, &prefix()).unwrap();
        assert_eq!(ids(&out), ["a"]);
        let v: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(v["next_cursor"], "c1");
    }

    #[test]
    fn list_accepts_a_bare_array_and_drops_odd_entries() {
        let body = json!([
            {"id": "t_acme__x", "extra": 1},
            {"id": "t_acme__"},
            {"id": 7},
            {"name": "t_acme__y"},
            "t_acme__z",
            {"id": "t_acme"},
            {"id": "T_ACME__w"},
        ]);
        let out = map_list_response(body.to_string().as_bytes(), &prefix()).unwrap();
        assert_eq!(ids(&out), ["x"]);
        let v: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(v[0]["extra"], 1);
    }

    #[test]
    fn list_refuses_other_shapes() {
        for body in [&b"not json"[..], b"{}", br#"{"namespaces":3}"#, b"42", b""] {
            assert_eq!(
                map_list_response(body, &prefix()),
                Err(MapError::InvalidBody),
                "{}",
                String::from_utf8_lossy(body)
            );
        }
        assert_eq!(
            MapError::InvalidBody.to_string(),
            "upstream response body is not the documented shape"
        );
    }

    fn meta<'b>(body: &'b [u8], p: Option<&ListPrefix>) -> Result<Cow<'b, [u8]>, MapError> {
        map_metadata_response(
            body,
            &PhysicalNamespace::parse("t_acme__orders").unwrap(),
            LogicalNamespaceRef::parse("orders").unwrap(),
            p,
        )
    }

    #[test]
    fn metadata_without_a_name_is_returned_as_is() {
        let body = br#"{"approx_row_count":3,"encryption":{"mode":"default"}}"#;
        assert!(matches!(meta(body, Some(&prefix())), Ok(Cow::Borrowed(b)) if b == body));
        // Not JSON, but never parsed, because nothing in it needs mapping.
        assert!(matches!(meta(b"\x00garbage", None), Ok(Cow::Borrowed(_))));
    }

    #[test]
    fn metadata_names_map_back_to_logical() {
        let body = json!({
            "id": "t_acme__orders",
            "branching": {"source_namespace": "t_acme__base", "other": "t_acme__keep"},
            "list": [{"namespace": "t_acme__orders"}],
            "note": "t_acme__orders",
        })
        .to_string();
        let out = meta(body.as_bytes(), Some(&prefix())).unwrap();
        let v: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(v["id"], "orders");
        assert_eq!(v["branching"]["source_namespace"], "base");
        assert_eq!(v["branching"]["other"], "t_acme__keep");
        assert_eq!(v["list"][0]["namespace"], "orders");
        assert_eq!(v["note"], "t_acme__orders");
        // Without a prefix only the exact physical name maps.
        let out = meta(body.as_bytes(), None).unwrap();
        let v: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(v["branching"]["source_namespace"], "t_acme__base");
        assert_eq!(v["id"], "orders");
    }

    /// P18-AC1: a branched namespace's `branching.parent` is the client's
    /// name for it; a `parent` anywhere else is not a namespace.
    #[test]
    fn p18_ac1_branching_parent_maps_back_to_logical() {
        let body = json!({
            "branching": {"parent": "t_acme__base"},
            "parent": "t_acme__base",
        })
        .to_string();
        let out = meta(body.as_bytes(), Some(&prefix())).unwrap();
        let v: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(v["branching"]["parent"], "base");
        assert_eq!(v["parent"], "t_acme__base");
    }

    #[test]
    fn a_name_deep_in_an_array_is_mapped_even_after_unchanged_elements() {
        let body = br#"{"list":[{"x":1},{"namespace":"t_acme__orders"}]}"#;
        let out = meta(body, Some(&prefix())).unwrap();
        let v: Value = serde_json::from_slice(&out).unwrap();
        assert_eq!(v["list"][1]["namespace"], "orders");
    }

    #[test]
    fn metadata_that_mentions_a_name_only_elsewhere_keeps_its_bytes() {
        let body = br#"{"note":"t_acme__orders", "id":"t_acme__"}"#;
        assert!(matches!(meta(body, Some(&prefix())), Ok(Cow::Borrowed(b)) if b == body));
        assert_eq!(
            meta(br#"{"id":"t_acme__orders""#, None),
            Err(MapError::InvalidBody)
        );
    }

    proptest! {
        #[test]
        fn every_listed_id_came_from_inside_the_tenant(
            raw in prop::collection::vec("(t_acme__|t_other__|t_acm|)[a-z]{0,4}", 0..12)
        ) {
            let body = json!({"namespaces": raw.iter().map(|id| json!({"id": id})).collect::<Vec<_>>()});
            let out = map_list_response(body.to_string().as_bytes(), &prefix()).unwrap();
            let seen = ids(&out);
            let want: Vec<String> = raw
                .iter()
                .filter_map(|id| id.strip_prefix("t_acme__").filter(|r| !r.is_empty()))
                .map(str::to_owned)
                .collect();
            prop_assert_eq!(seen, want);
        }
    }
}
