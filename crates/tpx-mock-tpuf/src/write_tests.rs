use super::*;
use std::time::{Duration, UNIX_EPOCH};

const CTX: &str = "encryption_context";

fn t(s: u64) -> SystemTime {
    UNIX_EPOCH + Duration::from_secs(s)
}

#[allow(clippy::needless_pass_by_value)] // call sites read better with json! inline
fn write(store: &mut Store, ns: &str, body: Value) -> Result<Value, ApiError> {
    apply(store, ns, &body, CTX, t(10))
}

fn ids(store: &Store, ns: &str) -> Vec<Value> {
    store.namespaces[ns]
        .docs
        .keys()
        .map(DocId::to_value)
        .collect()
}

#[test]
fn upserts_patches_and_deletes_by_row_and_column() {
    let mut s = Store::default();
    let r = write(
        &mut s,
        "a",
        json!({"upsert_rows": [{"id": 1, "x": "a"}, {"id": "u", "x": "b"}]}),
    )
    .unwrap();
    assert_eq!(r["rows_upserted"], 2);
    assert_eq!(r["status"], "OK");
    let cols = json!({"upsert_columns": {"id": [2, 3], "x": ["c", null]}});
    write(&mut s, "a", cols).unwrap();
    assert!(!s.namespaces["a"].docs[&DocId::Uint(3)].contains_key("x"));
    let r = write(&mut s, "a", json!({"patch_rows": [{"id": 1, "x": "z", "y": 1}, {"id": 9, "x": 0}],
        "patch_columns": {"id": [2], "x": [null]}, "deletes": [3, 99], "return_affected_ids": true}))
    .unwrap();
    assert_eq!(r["rows_patched"], 2);
    assert_eq!(r["deleted_ids"], json!([3]));
    assert_eq!(r["patched_ids"], json!([1, 2]));
    assert!(r.get("upserted_ids").is_none());
    let docs = &s.namespaces["a"].docs;
    assert_eq!(docs[&DocId::Uint(1)]["x"], "z");
    assert!(!docs[&DocId::Uint(2)].contains_key("x"));
    assert_eq!(ids(&s, "a"), [json!(1), json!(2), json!("u")]);
    assert_eq!(s.namespaces["a"].updated_at, t(10));
}

#[test]
fn filter_writes_apply_before_row_writes() {
    let mut s = Store::default();
    write(
        &mut s,
        "a",
        json!({"upsert_rows": [{"id": 1, "k": 1}, {"id": 2, "k": 2}, {"id": 3, "k": 3}]}),
    )
    .unwrap();
    let r = write(
        &mut s,
        "a",
        json!({"delete_by_filter": ["k", "Eq", 1],
        "patch_by_filter": {"filters": ["k", "Gte", 2], "patch": {"p": true}}}),
    )
    .unwrap();
    assert_eq!(
        (r["rows_deleted"].clone(), r["rows_patched"].clone()),
        (json!(1), json!(2))
    );
    assert_eq!(s.namespaces["a"].docs[&DocId::Uint(3)]["p"], true);
}

#[test]
fn namespaces_need_documents_or_create_namespace() {
    let mut s = Store::default();
    assert_eq!(
        write(&mut s, "a", json!({"deletes": [1]}))
            .unwrap_err()
            .status,
        404
    );
    let no = json!({"upsert_rows": [{"id": 1}], "create_namespace": false});
    assert_eq!(write(&mut s, "a", no).unwrap_err().status, 404);
    write(
        &mut s,
        "a",
        json!({"create_namespace": true, "schema": {"id": "uint"}}),
    )
    .unwrap();
    assert!(s.namespaces["a"].docs.is_empty());
    assert_eq!(s.namespaces["a"].schema["id"], json!({"type": "uint"}));
}

#[test]
fn schema_changes_merge_and_drop() {
    let mut schema = Map::new();
    merge_schema(
        &mut schema,
        json!({"a": "string", "b": {"type": "int", "filterable": false}})
            .as_object()
            .unwrap(),
    );
    assert_eq!(schema["b"]["filterable"], false);
    merge_schema(
        &mut schema,
        json!({"a": {"drop": true}}).as_object().unwrap(),
    );
    assert!(!schema.contains_key("a"));
}

#[test]
fn copy_and_branch_take_the_source_documents() {
    let mut s = Store::default();
    write(
        &mut s,
        "src",
        json!({"upsert_rows": [{"id": 1}], "schema": {"x": "string"}}),
    )
    .unwrap();
    write(&mut s, "c", json!({"copy_from_namespace": "src"})).unwrap();
    write(
        &mut s,
        "b",
        json!({"branch_from_namespace": {"source_namespace": "src"}}),
    )
    .unwrap();
    assert_eq!(ids(&s, "c"), [json!(1)]);
    assert_eq!(ids(&s, "b"), [json!(1)]);
    assert!(s.namespaces["c"].schema.contains_key("x"));
    assert_eq!(
        write(&mut s, "d", json!({"copy_from_namespace": "nope"}))
            .unwrap_err()
            .status,
        404
    );
    let bad = json!({"copy_from_namespace": {"source_region": "x"}});
    assert_eq!(write(&mut s, "d", bad).unwrap_err().status, 400);
}

#[test]
fn refusals_leave_the_namespace_untouched() {
    let mut s = Store::default();
    write(&mut s, "a", json!({"upsert_rows": [{"id": 1}]})).unwrap();
    let bad_cols = json!({"upsert_rows": [{"id": 2}], "upsert_columns": {"id": [3], "x": []}});
    assert_eq!(write(&mut s, "a", bad_cols).unwrap_err().status, 400);
    assert_eq!(
        write(&mut s, "a", json!({"upsert_rows": [{"x": 1}]}))
            .unwrap_err()
            .status,
        400
    );
    assert_eq!(
        write(&mut s, "a", json!({"deletes": [-1]}))
            .unwrap_err()
            .status,
        400
    );
    assert_eq!(ids(&s, "a"), [json!(1)]);
    let e = write(&mut s, "a", json!({"upsert_condition": ["x", "Eq", 1]})).unwrap_err();
    assert!(e.message.starts_with("mock_unsupported"));
    s.namespaces.get_mut("a").unwrap().read_only = true;
    assert_eq!(
        write(&mut s, "a", json!({"deletes": [1]}))
            .unwrap_err()
            .status,
        403
    );
}

#[test]
fn encryption_is_fixed_by_the_first_write() {
    let mut s = Store::default();
    let k = json!({"mode": "customer-managed", "key_name": "K", CTX: {"t": "C"}});
    write(
        &mut s,
        "a",
        json!({"upsert_rows": [{"id": 1}], "encryption": k}),
    )
    .unwrap();
    write(&mut s, "a", json!({"upsert_rows": [{"id": 2}]})).unwrap();
    write(
        &mut s,
        "a",
        json!({"upsert_rows": [{"id": 3}], "encryption": k}),
    )
    .unwrap();
    let k2 = json!({"mode": "customer-managed", "key_name": "K2", CTX: {"t": "C"}});
    assert_eq!(
        write(&mut s, "a", json!({"deletes": [1], "encryption": k2}))
            .unwrap_err()
            .status,
        400
    );
    assert_eq!(ids(&s, "a").len(), 3);
    assert_eq!(s.namespaces["a"].encryption.to_value(CTX), k);
    let bad = json!({"upsert_rows": [{"id": 1}], "encryption": {"mode": "x"}});
    assert!(write(&mut s, "b", bad).is_err());
}
