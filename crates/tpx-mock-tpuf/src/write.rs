//! Writes: upserts, patches and deletes by row, column and filter, schema
//! changes, and copy or branch from another namespace. Each write applies to
//! a copy of the namespace and commits only if every part succeeds.

use std::time::SystemTime;

use axum::http::StatusCode;
use serde_json::{Map, Value, json};

use crate::encryption::{Encryption, settle};
use crate::error::ApiError;
use crate::filter::matches;
use crate::store::{Doc, DocId, Namespace, Store};

/// Fields turbopuffer accepts that the mock does not model.
const UNMODELLED: &[&str] = &["upsert_condition", "patch_condition", "delete_condition"];

#[derive(Debug, Default)]
struct Counts {
    upserted: Vec<Value>,
    patched: Vec<Value>,
    deleted: Vec<Value>,
}

/// `POST /v2/namespaces/{ns}`.
///
/// # Errors
///
/// Turbopuffer's refusals (missing namespace or source, changed encryption,
/// read-only namespace, malformed rows) and `mock_unsupported`.
pub fn apply(
    store: &mut Store,
    ns: &str,
    body: &Value,
    context_field: &str,
    now: SystemTime,
) -> Result<Value, ApiError> {
    if let Some(f) = UNMODELLED.iter().find(|f| body.get(**f).is_some()) {
        return Err(ApiError::unsupported(f));
    }
    let requested = match body.get("encryption") {
        Some(e) => Some(Encryption::parse(e, context_field)?),
        None => None,
    };
    let source = source_of(body)?;
    let existing = store.namespaces.get(ns);
    if existing.is_some_and(|n| n.read_only) {
        return Err(ApiError::new(
            StatusCode::FORBIDDEN,
            "namespace is read-only",
        ));
    }
    let encryption = settle(existing.map(|n| &n.encryption), requested)?;
    let mut target = if let Some(n) = existing {
        n.clone()
    } else {
        let creates = source.is_some()
            || non_empty(&body["upsert_rows"])
            || non_empty(&body["upsert_columns"]["id"])
            || body["create_namespace"] == json!(true);
        if !creates || body["create_namespace"] == json!(false) {
            return Err(ApiError::no_namespace(ns));
        }
        Namespace::new(encryption, now)
    };
    if let Some(src) = source {
        let from = store.get(&src)?;
        target.docs.extend(from.docs.clone());
        for (k, v) in &from.schema {
            target.schema.entry(k.clone()).or_insert_with(|| v.clone());
        }
    }
    let mut counts = Counts::default();
    apply_parts(&mut target, body, &mut counts)?;
    target.updated_at = now;
    store.namespaces.insert(ns.to_owned(), target);
    Ok(result(&counts, body))
}

fn non_empty(v: &Value) -> bool {
    v.as_array().is_some_and(|a| !a.is_empty())
}

/// The source namespace of `copy_from_namespace` or `branch_from_namespace`,
/// as a name or as `{"source_namespace": ...}`.
fn source_of(body: &Value) -> Result<Option<String>, ApiError> {
    let given = body
        .get("copy_from_namespace")
        .or_else(|| body.get("branch_from_namespace"));
    match given {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(v) => v["source_namespace"]
            .as_str()
            .map(|s| Some(s.to_owned()))
            .ok_or_else(|| ApiError::bad_request("source_namespace is required")),
    }
}

/// Filter deletes, filter patches, upserts, patches, then deletes.
fn apply_parts(ns: &mut Namespace, body: &Value, counts: &mut Counts) -> Result<(), ApiError> {
    if let Some(schema) = body.get("schema").and_then(Value::as_object) {
        merge_schema(&mut ns.schema, schema);
    }
    if let Some(f) = body.get("delete_by_filter").filter(|v| !v.is_null()) {
        let ids = matching(ns, f)?;
        for id in ids {
            ns.docs.remove(&id);
            counts.deleted.push(id.to_value());
        }
    }
    if let Some(p) = body.get("patch_by_filter").filter(|v| !v.is_null()) {
        let patch = p["patch"].as_object().cloned().unwrap_or_default();
        for id in matching(ns, &p["filters"])? {
            if let Some(doc) = ns.docs.get_mut(&id) {
                merge(doc, &patch);
                counts.patched.push(id.to_value());
            }
        }
    }
    for mut row in rows(&body["upsert_rows"], &body["upsert_columns"])? {
        let id = DocId::parse(&row["id"])?;
        row.retain(|_, v| !v.is_null());
        counts.upserted.push(id.to_value());
        ns.docs.insert(id, row);
    }
    for row in rows(&body["patch_rows"], &body["patch_columns"])? {
        let id = DocId::parse(&row["id"])?;
        if let Some(doc) = ns.docs.get_mut(&id) {
            merge(doc, &row);
            counts.patched.push(id.to_value());
        }
    }
    for v in body["deletes"].as_array().into_iter().flatten() {
        if ns.docs.remove(&DocId::parse(v)?).is_some() {
            counts.deleted.push(v.clone());
        }
    }
    Ok(())
}

fn matching(ns: &Namespace, f: &Value) -> Result<Vec<DocId>, ApiError> {
    let mut out = Vec::new();
    for (id, doc) in &ns.docs {
        if matches(doc, f)? {
            out.push(id.clone());
        }
    }
    Ok(out)
}

/// Set every attribute in `patch` on `doc`, except `id`; `null` removes it.
fn merge(doc: &mut Doc, patch: &Map<String, Value>) {
    for (k, v) in patch.iter().filter(|(k, _)| *k != "id") {
        if v.is_null() {
            doc.remove(k);
        } else {
            doc.insert(k.clone(), v.clone());
        }
    }
}

/// Declared attributes: a bare type becomes `{"type": ...}`, `{"drop": true}`
/// removes the declaration.
pub fn merge_schema(schema: &mut Map<String, Value>, change: &Map<String, Value>) {
    for (k, v) in change {
        match v {
            Value::String(t) => {
                schema.insert(k.clone(), json!({"type": t}));
            }
            v if v["drop"] == json!(true) => {
                schema.remove(k);
            }
            v => {
                schema.insert(k.clone(), v.clone());
            }
        }
    }
}

/// Row-format and column-format documents as rows, rows first. A `null`
/// column value stays in the row: an upsert drops it, a patch removes the
/// attribute.
fn rows(row_list: &Value, columns: &Value) -> Result<Vec<Doc>, ApiError> {
    let mut out = Vec::new();
    for r in row_list.as_array().into_iter().flatten() {
        let doc = r
            .as_object()
            .filter(|d| d.contains_key("id"))
            .ok_or_else(|| ApiError::bad_request("every row needs an id"))?;
        out.push(doc.clone());
    }
    let Some(cols) = columns.as_object() else {
        return Ok(out);
    };
    let n = cols.get("id").and_then(Value::as_array).map_or(0, Vec::len);
    for (k, v) in cols {
        if v.as_array().map(Vec::len) != Some(n) {
            return Err(ApiError::bad_request(format!(
                "column {k} must be an array of {n} values"
            )));
        }
    }
    for i in 0..n {
        let doc: Doc = cols
            .iter()
            .map(|(k, v)| (k.clone(), v[i].clone()))
            .collect();
        out.push(doc);
    }
    Ok(out)
}

fn result(c: &Counts, body: &Value) -> Value {
    let affected = c.upserted.len() + c.patched.len() + c.deleted.len();
    let mut r = json!({
        "status": "OK",
        "message": "write succeeded",
        "rows_affected": affected,
        "rows_upserted": c.upserted.len(),
        "rows_patched": c.patched.len(),
        "rows_deleted": c.deleted.len(),
        "billing": {"billable_logical_bytes_written": body.to_string().len()},
        "performance": {"server_total_ms": 0},
    });
    if body["return_affected_ids"] == json!(true) {
        for (key, ids) in [
            ("upserted_ids", &c.upserted),
            ("patched_ids", &c.patched),
            ("deleted_ids", &c.deleted),
        ] {
            if !ids.is_empty() {
                r[key] = Value::Array(ids.clone());
            }
        }
    }
    r
}

#[cfg(test)]
#[path = "write_tests.rs"]
mod tests;
