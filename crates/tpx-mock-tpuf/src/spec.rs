//! Request validation against the checked-in `openapi.yml`.
//!
//! OpenAPI 3.1 schemas are JSON Schema 2020-12, so each request body schema is
//! compiled as is, with the document's `components` beside it so that
//! `#/components/schemas/...` references resolve. Nothing is copied by hand,
//! so the mock checks what the spec says and no more: the spec leaves `Write`
//! open, which is why unknown top-level write fields pass.

use std::collections::HashMap;

use jsonschema::Validator;
use serde_json::Value;

/// The spec, verbatim.
pub const OPENAPI: &str = include_str!("../spec/openapi.yml");

/// A request body the spec defines a schema for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Body {
    /// `POST /v2/namespaces/{ns}`.
    Write,
    /// `POST /v2/namespaces/{ns}/query` with one query.
    Query,
    /// `POST /v2/namespaces/{ns}/query` with `queries`.
    MultiQuery,
    /// `POST /v2/namespaces/{ns}/explain_query`.
    ExplainQuery,
    /// `POST /v2/namespaces/{ns}/async`.
    AsyncCopy,
    /// `POST /v1/namespaces/{ns}/schema`.
    UpdateSchema,
    /// `PATCH /v1/namespaces/{ns}/metadata`.
    PatchMetadata,
    /// `POST /v1/namespaces/{ns}/_debug/recall`.
    Recall,
}

/// Where each body's schema sits in the document: path key and method.
const LOCATIONS: &[(Body, &str, &str)] = &[
    (Body::Write, "/v2/namespaces/{namespace}", "post"),
    (Body::Query, "/v2/namespaces/{namespace}/query", "post"),
    (
        Body::MultiQuery,
        "/v2/namespaces/{namespace}/query?stainless_overload=multiQuery",
        "post",
    ),
    (
        Body::ExplainQuery,
        "/v2/namespaces/{namespace}/explain_query",
        "post",
    ),
    (
        Body::AsyncCopy,
        "/v2/namespaces/{namespace}/async?stainless_overload=startCopyFrom",
        "post",
    ),
    (
        Body::UpdateSchema,
        "/v1/namespaces/{namespace}/schema",
        "post",
    ),
    (
        Body::PatchMetadata,
        "/v1/namespaces/{namespace}/metadata",
        "patch",
    ),
    (
        Body::Recall,
        "/v1/namespaces/{namespace}/_debug/recall",
        "post",
    ),
];

/// Compiled validators, one per body.
pub struct Spec {
    validators: HashMap<Body, Validator>,
}

impl std::fmt::Debug for Spec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Spec")
            .field("bodies", &self.validators.len())
            .finish()
    }
}

/// The spec as JSON.
///
/// # Errors
///
/// The YAML does not parse.
pub fn document() -> Result<Value, String> {
    serde_norway::from_str(OPENAPI).map_err(|e| format!("openapi.yml: {e}"))
}

/// Every `(method, path)` the spec declares, overload suffixes stripped.
#[must_use]
pub fn operations(doc: &Value) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (path, item) in doc["paths"].as_object().into_iter().flatten() {
        let path = path.split('?').next().unwrap_or(path);
        for method in item.as_object().into_iter().flatten().map(|(m, _)| m) {
            out.push((method.to_uppercase(), path.to_owned()));
        }
    }
    out
}

impl Spec {
    /// Compile every body schema in `openapi.yml`.
    ///
    /// # Errors
    ///
    /// The document does not parse, a location is missing, or a schema does
    /// not compile.
    pub fn load() -> Result<Self, String> {
        let doc = document()?;
        let mut validators = HashMap::new();
        for (body, path, method) in LOCATIONS {
            let schema = &doc["paths"][*path][*method]["requestBody"]["content"]["application/json"]
                ["schema"];
            let Value::Object(schema) = schema else {
                return Err(format!(
                    "openapi.yml: no request schema for {method} {path}"
                ));
            };
            let mut root = schema.clone();
            root.insert("components".into(), doc["components"].clone());
            let v = jsonschema::draft202012::new(&Value::Object(root))
                .map_err(|e| format!("openapi.yml: {method} {path}: {e}"))?;
            validators.insert(*body, v);
        }
        Ok(Self { validators })
    }

    /// Check `value` against `body`'s schema.
    ///
    /// # Errors
    ///
    /// Up to three violations, each with its location in the instance.
    pub fn validate(&self, body: Body, value: &Value) -> Result<(), String> {
        let Some(v) = self.validators.get(&body) else {
            return Ok(());
        };
        let errors: Vec<String> = v
            .iter_errors(value)
            .take(3)
            .map(|e| {
                let at = e.instance_path().to_string();
                let at = if at.is_empty() { "/".to_owned() } else { at };
                format!("{at}: {e}")
            })
            .collect();
        if errors.is_empty() {
            Ok(())
        } else {
            Err(errors.join("; "))
        }
    }
}

/// Check the list route's query parameters: `page_size` is an integer from 1
/// to 1000. `cursor` and `prefix` are free strings.
///
/// # Errors
///
/// The violation.
pub fn validate_list(page_size: Option<&str>) -> Result<(), String> {
    match page_size.map(str::parse::<i64>) {
        None => Ok(()),
        Some(Ok(n)) if (1..=1000).contains(&n) => Ok(()),
        Some(_) => Err("page_size: must be an integer from 1 to 1000".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::LazyLock;

    static SPEC: LazyLock<Spec> = LazyLock::new(|| Spec::load().unwrap());

    #[test]
    fn writes_with_unknown_fields_pass_and_wrong_types_fail() {
        let ok = json!({"upsert_rows": [{"id": 1, "x": "y"}], "not_a_field": true});
        SPEC.validate(Body::Write, &ok).unwrap();
        let err = SPEC
            .validate(Body::Write, &json!({"upsert_rows": {"id": 1}}))
            .unwrap_err();
        assert!(err.contains("/upsert_rows"), "{err}");
        let err = SPEC
            .validate(Body::Write, &json!({"upsert_rows": [{"x": 1}]}))
            .unwrap_err();
        assert!(err.contains("id"), "{err}");
    }

    #[test]
    fn encryption_must_match_one_of_the_spec_shapes() {
        let cmek = json!({"mode": "customer-managed", "key_name": "k",
            "encryption_context": {"a": "b"}});
        SPEC.validate(Body::Write, &json!({"encryption": cmek}))
            .unwrap();
        SPEC.validate(Body::Write, &json!({"encryption": {"mode": "default"}}))
            .unwrap();
        for bad in [
            json!({"mode": "customer-managed"}),
            json!({"mode": "customer-managed", "key_name": "k", "encryption_context": {"a": 1}}),
            json!({"mode": "nope"}),
        ] {
            assert!(
                SPEC.validate(Body::Write, &json!({"encryption": bad}))
                    .is_err()
            );
        }
    }

    #[test]
    fn every_body_compiles_and_checks_something() {
        let bad = [
            (Body::Write, json!({"deletes": "x"})),
            (Body::Query, json!({"top_k": -1})),
            (Body::MultiQuery, json!({"queries": 1})),
            (Body::ExplainQuery, json!({"top_k": "x"})),
            (Body::AsyncCopy, json!({"source_namespace": 7})),
            (Body::UpdateSchema, json!({"x": {"type": 5}})),
            (Body::PatchMetadata, json!({"read_only": 3})),
            (Body::Recall, json!({"num": -1})),
        ];
        assert_eq!(bad.len(), LOCATIONS.len());
        for (body, value) in bad {
            assert!(
                SPEC.validate(body, &value).is_err(),
                "{body:?} accepted {value}"
            );
        }
        assert!(
            SPEC.validate(Body::AsyncCopy, &json!({"source_namespace": "s"}))
                .is_ok()
        );
    }

    #[test]
    fn list_page_size_is_bounded() {
        assert!(validate_list(None).is_ok());
        assert!(validate_list(Some("1000")).is_ok());
        assert!(validate_list(Some("0")).is_err());
        assert!(validate_list(Some("x")).is_err());
    }

    #[test]
    fn operations_lists_every_declared_route() {
        let ops = operations(&document().unwrap());
        assert!(ops.contains(&("GET".into(), "/v1/namespaces".into())));
        assert!(ops.contains(&("DELETE".into(), "/v2/namespaces/{namespace}".into())));
    }
}
