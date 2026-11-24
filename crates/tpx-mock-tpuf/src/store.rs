//! In-memory namespaces.

use std::collections::{BTreeMap, HashMap};
use std::time::SystemTime;

use serde_json::{Map, Value, json};

use crate::encryption::Encryption;
use crate::error::ApiError;

/// A document id: turbopuffer allows an unsigned integer or a string (UUIDs
/// are strings here). Integers sort before strings.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DocId {
    /// An unsigned 64-bit id.
    Uint(u64),
    /// A string or UUID id.
    Str(String),
}

impl DocId {
    /// Parse an id value.
    ///
    /// # Errors
    ///
    /// Anything other than a non-negative integer or a string.
    pub fn parse(v: &Value) -> Result<Self, ApiError> {
        match v {
            Value::Number(n) => n
                .as_u64()
                .map(Self::Uint)
                .ok_or_else(|| ApiError::bad_request(format!("invalid id {v}"))),
            Value::String(s) => Ok(Self::Str(s.clone())),
            _ => Err(ApiError::bad_request(format!("invalid id {v}"))),
        }
    }

    /// The id as JSON.
    #[must_use]
    pub fn to_value(&self) -> Value {
        match self {
            Self::Uint(n) => json!(n),
            Self::Str(s) => json!(s),
        }
    }
}

/// One document: its attributes, `id` included.
pub type Doc = Map<String, Value>;

/// One namespace.
#[derive(Debug, Clone)]
pub struct Namespace {
    /// Documents by id.
    pub docs: BTreeMap<DocId, Doc>,
    /// Declared attribute schema: name to `AttributeSchemaConfig`.
    pub schema: Map<String, Value>,
    /// Fixed by the first write that created the namespace.
    pub encryption: Encryption,
    /// Creation time.
    pub created_at: SystemTime,
    /// Last write time.
    pub updated_at: SystemTime,
    /// Pinned read replicas, if pinned.
    pub pinning: Option<u64>,
    /// Whether writes are refused.
    pub read_only: bool,
}

impl Namespace {
    /// An empty namespace created at `now`.
    #[must_use]
    pub fn new(encryption: Encryption, now: SystemTime) -> Self {
        Self {
            docs: BTreeMap::new(),
            schema: Map::new(),
            encryption,
            created_at: now,
            updated_at: now,
            pinning: None,
            read_only: false,
        }
    }

    /// The schema as turbopuffer reports it: declared attributes, plus a type
    /// inferred from the documents for every other attribute.
    #[must_use]
    pub fn effective_schema(&self) -> Map<String, Value> {
        let mut out = self.schema.clone();
        for doc in self.docs.values() {
            for (k, v) in doc {
                if !out.contains_key(k)
                    && let Some(t) = infer_type(v)
                {
                    out.insert(k.clone(), json!({"type": t}));
                }
            }
        }
        out
    }

    /// Approximate logical bytes: the JSON size of every document.
    #[must_use]
    pub fn logical_bytes(&self) -> u64 {
        self.docs
            .values()
            .map(|d| Value::Object(d.clone()).to_string().len() as u64)
            .sum()
    }
}

/// The turbopuffer type of a JSON value, when it has an obvious one.
fn infer_type(v: &Value) -> Option<String> {
    Some(match v {
        Value::Bool(_) => "bool".into(),
        Value::String(_) => "string".into(),
        Value::Number(n) if n.is_u64() => "uint".into(),
        Value::Number(n) if n.is_i64() => "int".into(),
        Value::Number(_) => "float".into(),
        Value::Array(items) => match items.first() {
            Some(Value::Number(_)) if items.iter().all(Value::is_f64) => {
                format!("[{}]f32", items.len())
            }
            Some(first) => format!("[]{}", infer_type(first)?),
            None => return None,
        },
        Value::Null | Value::Object(_) => return None,
    })
}

/// Every namespace and every async operation.
#[derive(Debug, Default)]
pub struct Store {
    /// Namespaces by name.
    pub namespaces: BTreeMap<String, Namespace>,
    /// Finished async operations by token: the namespace and the
    /// `CopyFromNamespaceOperation` body.
    pub operations: HashMap<String, (String, Value)>,
    next_operation: u64,
}

impl Store {
    /// The namespace, or a 404.
    ///
    /// # Errors
    ///
    /// The namespace does not exist.
    pub fn get(&self, ns: &str) -> Result<&Namespace, ApiError> {
        self.namespaces
            .get(ns)
            .ok_or_else(|| ApiError::no_namespace(ns))
    }

    /// The namespace mutably, or a 404.
    ///
    /// # Errors
    ///
    /// The namespace does not exist.
    pub fn get_mut(&mut self, ns: &str) -> Result<&mut Namespace, ApiError> {
        self.namespaces
            .get_mut(ns)
            .ok_or_else(|| ApiError::no_namespace(ns))
    }

    /// A fresh operation token.
    pub fn next_token(&mut self) -> String {
        self.next_operation += 1;
        format!("op-{}", self.next_operation)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_parse_and_order_integers_first() {
        let a = DocId::parse(&json!(2)).unwrap();
        let b = DocId::parse(&json!("1")).unwrap();
        assert!(a < b);
        assert_eq!(b.to_value(), json!("1"));
        assert_eq!(a.to_value(), json!(2));
        for bad in [json!(-1), json!(1.5), json!(null), json!([1])] {
            assert!(DocId::parse(&bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn schema_is_declared_then_inferred() {
        let mut ns = Namespace::new(Encryption::Default, SystemTime::UNIX_EPOCH);
        ns.schema.insert(
            "title".into(),
            json!({"type": "string", "filterable": false}),
        );
        let doc = json!({"id": 1, "title": "t", "n": -2, "f": 1.5, "b": true,
            "v": [0.5, 1.5], "tags": ["a"], "u": 3, "none": null, "empty": [], "obj": {}});
        ns.docs
            .insert(DocId::Uint(1), doc.as_object().unwrap().clone());
        let s = ns.effective_schema();
        assert_eq!(s["title"]["filterable"], json!(false));
        assert_eq!(s["id"]["type"], "uint");
        assert_eq!(s["n"]["type"], "int");
        assert_eq!(s["f"]["type"], "float");
        assert_eq!(s["b"]["type"], "bool");
        assert_eq!(s["v"]["type"], "[2]f32");
        assert_eq!(s["tags"]["type"], "[]string");
        assert_eq!(s["u"]["type"], "uint");
        assert!(!s.contains_key("none") && !s.contains_key("empty") && !s.contains_key("obj"));
        assert!(ns.logical_bytes() > 0);
    }

    #[test]
    fn missing_namespaces_are_404_and_tokens_are_unique() {
        let mut s = Store::default();
        assert_eq!(s.get("x").unwrap_err().status.as_u16(), 404);
        assert!(s.get_mut("x").is_err());
        assert_ne!(s.next_token(), s.next_token());
    }
}
