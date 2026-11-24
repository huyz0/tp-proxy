//! The routes around the documents: metadata, schema, list, delete, cache
//! warm, recall, explain, and async copy with its operation poll.

use std::time::SystemTime;

use serde_json::{Map, Value, json};

use crate::error::ApiError;
use crate::store::{Namespace, Store};
use crate::time::rfc3339;
use crate::write;

/// Default `page_size` for the list route; `spec::validate_list` caps it at 1000.
const PAGE_SIZE: usize = 100;

/// `GET /v2/namespaces/{ns}/metadata`.
#[must_use]
pub fn metadata(ns: &Namespace, context_field: &str) -> Value {
    let mut m = json!({
        "schema": ns.effective_schema(),
        "approx_row_count": ns.docs.len(),
        "approx_logical_bytes": ns.logical_bytes(),
        "created_at": rfc3339(ns.created_at),
        "updated_at": rfc3339(ns.updated_at),
        "encryption": ns.encryption.to_value(context_field),
        "index": {"status": "up-to-date"},
    });
    if let Some(replicas) = ns.pinning {
        m["pinning"] = json!({"replicas": replicas, "status": {
            "updated_at": rfc3339(ns.updated_at), "ready_replicas": replicas,
            "replicas": replicas, "utilization": 0.0}});
    }
    if ns.read_only {
        m["read_only"] = json!(true);
    }
    m
}

/// `PATCH /v1/namespaces/{ns}/metadata`: `pinning` (`null` or `false`
/// removes, `true` pins one replica, an object sets `replicas`) and
/// `read_only`.
pub fn patch_metadata(ns: &mut Namespace, body: &Value) {
    match body.get("pinning") {
        None => {}
        Some(Value::Null | Value::Bool(false)) => ns.pinning = None,
        Some(Value::Bool(true)) => ns.pinning = Some(1),
        Some(p) => ns.pinning = Some(p["replicas"].as_u64().unwrap_or(1)),
    }
    if let Some(ro) = body.get("read_only").and_then(Value::as_bool) {
        ns.read_only = ro;
    }
}

/// `POST /v1/namespaces/{ns}/schema`, answering with the whole schema.
pub fn update_schema(ns: &mut Namespace, body: &Value) -> Value {
    if let Some(change) = body.as_object() {
        write::merge_schema(&mut ns.schema, change);
    }
    Value::Object(ns.effective_schema())
}

/// `GET /v1/namespaces`: names in order, filtered by `prefix`, paged after
/// `cursor`.
#[must_use]
pub fn list(
    store: &Store,
    prefix: Option<&str>,
    cursor: Option<&str>,
    page: Option<&str>,
) -> Value {
    let size = page
        .and_then(|p| p.parse::<usize>().ok())
        .unwrap_or(PAGE_SIZE);
    let mut names = store
        .namespaces
        .keys()
        .filter(|n| prefix.is_none_or(|p| n.starts_with(p)))
        .filter(|n| cursor.is_none_or(|c| n.as_str() > c));
    let page: Vec<&String> = names.by_ref().take(size).collect();
    let mut out = json!({"namespaces": page.iter().map(|n| json!({"id": n})).collect::<Vec<_>>()});
    if names.next().is_some()
        && let Some(last) = page.last()
    {
        out["next_cursor"] = json!(last);
    }
    out
}

/// `POST /v1/namespaces/{ns}/_debug/recall`: perfect recall, since every
/// search is exhaustive here.
#[must_use]
pub fn recall(ns: &Namespace) -> Value {
    let n = ns.docs.len();
    json!({"avg_recall": 1.0, "avg_exhaustive_count": n, "avg_ann_count": n})
}

/// `POST /v2/namespaces/{ns}/explain_query`.
#[must_use]
pub fn explain() -> Value {
    json!({"plan_text": "mock: exhaustive scan"})
}

/// `POST /v2/namespaces/{ns}/async`: the copy runs at once, and the token
/// polls as finished. Returns the token.
///
/// # Errors
///
/// The write's refusals, such as a missing source.
pub fn start_copy(
    store: &mut Store,
    ns: &str,
    body: &Value,
    context_field: &str,
    now: SystemTime,
) -> Result<String, ApiError> {
    let mut w = Map::new();
    w.insert(
        "copy_from_namespace".into(),
        json!({"source_namespace": body["source_namespace"]}),
    );
    if let Some(e) = body.get("dest_encryption") {
        w.insert("encryption".into(), e.clone());
    }
    let result = write::apply(store, ns, &Value::Object(w), context_field, now)?;
    let token = store.next_token();
    let op = json!({"status": "finished", "start_time": rfc3339(now),
        "finish_time": rfc3339(now), "result": {"success": result}});
    store.operations.insert(token.clone(), (ns.to_owned(), op));
    Ok(token)
}

/// `GET /v1/namespaces/{ns}/operations/{token}`.
///
/// # Errors
///
/// 404 for a token this namespace never started.
pub fn poll(store: &Store, ns: &str, token: &str) -> Result<Value, ApiError> {
    match store.operations.get(token) {
        Some((owner, op)) if owner == ns => Ok(op.clone()),
        _ => Err(ApiError::new(
            axum::http::StatusCode::NOT_FOUND,
            format!("operation '{token}' was not found"),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encryption::Encryption;
    use std::time::UNIX_EPOCH;

    const CTX: &str = "encryption_context";

    fn store(names: &[&str]) -> Store {
        let mut s = Store::default();
        for n in names {
            s.namespaces.insert(
                (*n).to_owned(),
                Namespace::new(Encryption::Default, UNIX_EPOCH),
            );
        }
        s
    }

    #[test]
    fn metadata_reports_every_required_field() {
        let mut ns = Namespace::new(Encryption::Default, UNIX_EPOCH);
        let m = metadata(&ns, CTX);
        for k in [
            "schema",
            "approx_row_count",
            "approx_logical_bytes",
            "created_at",
            "updated_at",
            "encryption",
            "index",
        ] {
            assert!(m.get(k).is_some(), "{k}");
        }
        assert!(m.get("pinning").is_none() && m.get("read_only").is_none());
        patch_metadata(&mut ns, &json!({"pinning": true, "read_only": true}));
        let m = metadata(&ns, CTX);
        assert_eq!(m["pinning"]["replicas"], 1);
        assert_eq!(m["read_only"], true);
        patch_metadata(&mut ns, &json!({"pinning": {"replicas": 3}}));
        assert_eq!(ns.pinning, Some(3));
        patch_metadata(&mut ns, &json!({"pinning": null, "read_only": false}));
        assert_eq!((ns.pinning, ns.read_only), (None, false));
        patch_metadata(&mut ns, &json!({}));
        assert_eq!(ns.pinning, None);
    }

    #[test]
    fn list_filters_by_prefix_and_pages() {
        let s = store(&["a1", "a2", "a3", "b1"]);
        let all = list(&s, None, None, None);
        assert_eq!(all["namespaces"].as_array().unwrap().len(), 4);
        assert!(all.get("next_cursor").is_none());
        let p = list(&s, Some("a"), None, Some("2"));
        assert_eq!(p["namespaces"], json!([{"id": "a1"}, {"id": "a2"}]));
        assert_eq!(p["next_cursor"], "a2");
        let p = list(&s, Some("a"), Some("a2"), Some("2"));
        assert_eq!(p["namespaces"], json!([{"id": "a3"}]));
        assert!(p.get("next_cursor").is_none());
    }

    #[test]
    fn schema_recall_and_explain() {
        let mut ns = Namespace::new(Encryption::Default, UNIX_EPOCH);
        let s = update_schema(&mut ns, &json!({"t": "string"}));
        assert_eq!(s["t"]["type"], "string");
        assert_eq!(recall(&ns)["avg_recall"], 1.0);
        assert!(explain()["plan_text"].is_string());
    }

    #[test]
    fn async_copy_finishes_at_once_and_polls_by_namespace() {
        let mut s = store(&["src"]);
        let body = json!({"source_namespace": "src", "dest_encryption": {"mode": "default"}});
        let token = start_copy(&mut s, "dst", &body, CTX, UNIX_EPOCH).unwrap();
        assert!(s.namespaces.contains_key("dst"));
        let op = poll(&s, "dst", &token).unwrap();
        assert_eq!(op["status"], "finished");
        assert_eq!(op["result"]["success"]["status"], "OK");
        assert_eq!(poll(&s, "other", &token).unwrap_err().status, 404);
        assert_eq!(poll(&s, "dst", "nope").unwrap_err().status, 404);
        let missing = json!({"source_namespace": "nope"});
        assert!(start_copy(&mut s, "x", &missing, CTX, UNIX_EPOCH).is_err());
    }
}
