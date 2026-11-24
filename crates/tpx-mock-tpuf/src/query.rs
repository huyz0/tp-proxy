//! Queries: filter, rank by `id` or an attribute, page, project, count.
//! Vector and full-text ranking are not modelled: any other `rank_by` ranks
//! by `id` ascending, so routing tests still get deterministic rows.

use serde_json::{Map, Value, json};

use crate::error::ApiError;
use crate::filter::{matches, order};
use crate::store::{Doc, Namespace};

const DEFAULT_TOP_K: usize = 10;

/// `POST /v2/namespaces/{ns}/query`, one query or `queries`.
///
/// # Errors
///
/// A malformed or unmodelled query.
pub fn run(ns: &Namespace, body: &Value) -> Result<Value, ApiError> {
    let size = ns.docs.len();
    let mut out = if let Some(queries) = body.get("queries") {
        if body.get("rerank_by").is_some() {
            return Err(ApiError::unsupported("multi-query rerank_by"));
        }
        let queries = queries.as_array().map_or(&[][..], Vec::as_slice);
        let results: Result<Vec<_>, _> = queries.iter().map(|q| single(ns, q)).collect();
        json!({"results": results?})
    } else {
        single(ns, body)?
    };
    out["billing"] =
        json!({"billable_logical_bytes_queried": 0, "billable_logical_bytes_returned": 0});
    out["performance"] = json!({"cache_hit_ratio": 1.0, "cache_temperature": "hot",
        "server_total_ms": 0, "query_execution_ms": 0, "exhaustive_search_count": 0,
        "approx_namespace_size": size});
    Ok(out)
}

/// One query's `SingleQueryResult`.
fn single(ns: &Namespace, q: &Value) -> Result<Value, ApiError> {
    if q.get("group_by").is_some() {
        return Err(ApiError::unsupported("group_by"));
    }
    let mut hits = Vec::new();
    for doc in ns.docs.values() {
        if q.get("filters").is_none_or(Value::is_null) || matches(doc, &q["filters"])? {
            hits.push(doc);
        }
    }
    let mut out = Map::new();
    if let Some(aggs) = q.get("aggregate_by").and_then(Value::as_object) {
        let mut values = Map::new();
        for (label, agg) in aggs {
            if agg != &json!(["Count"]) {
                return Err(ApiError::unsupported(&format!("aggregation {agg}")));
            }
            values.insert(label.clone(), json!(hits.len()));
        }
        out.insert("aggregations".into(), Value::Object(values));
    }
    match q.get("rank_by") {
        Some(rank) => {
            rank_rows(&mut hits, rank);
            let offset = usize_of(q.get("offset")).unwrap_or(0);
            let limit = match q.get("limit") {
                Some(Value::Object(l)) => usize_of(l.get("total")),
                other => usize_of(other),
            };
            let limit = usize_of(q.get("top_k")).or(limit);
            let limit = limit.unwrap_or(DEFAULT_TOP_K);
            let rows: Vec<Value> = hits
                .into_iter()
                .skip(offset)
                .take(limit)
                .map(|d| project(d, q))
                .collect();
            out.insert("rows".into(), Value::Array(rows));
        }
        None if out.is_empty() => {
            return Err(ApiError::bad_request("rank_by or aggregate_by is required"));
        }
        None => {}
    }
    Ok(Value::Object(out))
}

fn usize_of(v: Option<&Value>) -> Option<usize> {
    v.and_then(Value::as_u64)
        .and_then(|n| usize::try_from(n).ok())
}

/// Sort by `[attr, "asc"|"desc"]`; documents arrive in id order, which is
/// the fallback for every other ranking.
fn rank_rows(hits: &mut [&Doc], rank: &Value) {
    let Some([Value::String(attr), Value::String(dir)]) = rank.as_array().map(Vec::as_slice) else {
        return;
    };
    let desc = match dir.as_str() {
        "asc" => false,
        "desc" => true,
        _ => return,
    };
    let null = Value::Null;
    hits.sort_by(|a, b| {
        let (x, y) = (a.get(attr).unwrap_or(&null), b.get(attr).unwrap_or(&null));
        // Values of different kinds order by kind, so the comparator stays a
        // total order: `sort_by` may panic on one that is not.
        let o = order(x, y).unwrap_or_else(|| kind(x).cmp(&kind(y)));
        if desc { o.reverse() } else { o }
    });
}

/// Null, then booleans, numbers, strings, and everything else.
fn kind(v: &Value) -> u8 {
    match v {
        Value::Null => 0,
        Value::Bool(_) => 1,
        Value::Number(_) => 2,
        Value::String(_) => 3,
        Value::Array(_) | Value::Object(_) => 4,
    }
}

/// The attributes a row carries: `id`, plus `include_attributes` (`true` for
/// all, or a list), or everything but `exclude_attributes`.
fn project(doc: &Doc, q: &Value) -> Value {
    let keep = |k: &str| {
        if k == "id" {
            return true;
        }
        if let Some(ex) = q.get("exclude_attributes").and_then(Value::as_array) {
            return !ex.iter().any(|e| e == k);
        }
        match q.get("include_attributes") {
            Some(Value::Bool(b)) => *b,
            Some(Value::Array(list)) => list.iter().any(|e| e == k),
            _ => false,
        }
    };
    Value::Object(
        doc.iter()
            .filter(|(k, _)| keep(k))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encryption::Encryption;
    use crate::store::DocId;
    use std::time::SystemTime;

    fn ns() -> Namespace {
        let mut ns = Namespace::new(Encryption::Default, SystemTime::UNIX_EPOCH);
        for (id, n) in [(1, 30), (2, 10), (3, 20)] {
            let d = json!({"id": id, "n": n, "v": [0.1, 0.2]});
            ns.docs
                .insert(DocId::Uint(id), d.as_object().unwrap().clone());
        }
        ns
    }

    fn ids(v: &Value) -> Vec<u64> {
        v["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["id"].as_u64().unwrap())
            .collect()
    }

    #[test]
    fn ranks_filters_and_pages() {
        let ns = ns();
        assert_eq!(
            ids(&run(&ns, &json!({"rank_by": ["id", "asc"]})).unwrap()),
            [1, 2, 3]
        );
        assert_eq!(
            ids(&run(&ns, &json!({"rank_by": ["n", "desc"]})).unwrap()),
            [1, 3, 2]
        );
        assert_eq!(
            ids(&run(&ns, &json!({"rank_by": ["n", "asc"], "top_k": 2})).unwrap()),
            [2, 3]
        );
        let q = json!({"rank_by": ["id", "asc"], "limit": {"total": 1}, "offset": 1});
        assert_eq!(ids(&run(&ns, &q).unwrap()), [2]);
        assert_eq!(
            ids(&run(&ns, &json!({"rank_by": ["id", "asc"], "limit": 1})).unwrap()),
            [1]
        );
        let q = json!({"rank_by": ["id", "asc"], "filters": ["n", "Gte", 20]});
        assert_eq!(ids(&run(&ns, &q).unwrap()), [1, 3]);
    }

    #[test]
    fn other_rankings_fall_back_to_id_order() {
        let ns = ns();
        for rank in [
            json!(["v", "ANN", [0.1, 0.2]]),
            json!(["n", "sideways"]),
            json!("x"),
        ] {
            assert_eq!(
                ids(&run(&ns, &json!({"rank_by": rank})).unwrap()),
                [1, 2, 3]
            );
        }
    }

    #[test]
    fn projection_and_aggregation() {
        let ns = ns();
        let r = run(&ns, &json!({"rank_by": ["id", "asc"], "top_k": 1})).unwrap();
        assert_eq!(r["rows"][0], json!({"id": 1}));
        let r = run(
            &ns,
            &json!({"rank_by": ["id", "asc"], "include_attributes": ["n"]}),
        )
        .unwrap();
        assert_eq!(r["rows"][0], json!({"id": 1, "n": 30}));
        let r = run(
            &ns,
            &json!({"rank_by": ["id", "asc"], "include_attributes": true}),
        )
        .unwrap();
        assert!(r["rows"][0].get("v").is_some());
        let r = run(
            &ns,
            &json!({"rank_by": ["id", "asc"], "exclude_attributes": ["v"]}),
        )
        .unwrap();
        assert_eq!(r["rows"][0], json!({"id": 1, "n": 30}));
        let r = run(
            &ns,
            &json!({"aggregate_by": {"c": ["Count"]}, "filters": ["n", "Lt", 25]}),
        )
        .unwrap();
        assert_eq!(r["aggregations"]["c"], 2);
        assert!(r.get("rows").is_none());
        assert_eq!(r["performance"]["approx_namespace_size"], 3);
    }

    #[test]
    fn multi_query_answers_each_in_order() {
        let q = json!({"queries": [{"rank_by": ["id", "desc"], "top_k": 1},
            {"aggregate_by": {"c": ["Count"]}}]});
        let r = run(&ns(), &q).unwrap();
        assert_eq!(r["results"][0]["rows"][0]["id"], 3);
        assert_eq!(r["results"][1]["aggregations"]["c"], 3);
        assert!(r["billing"].is_object());
    }

    #[test]
    fn unmodelled_and_empty_queries_are_refused() {
        let ns = ns();
        for q in [
            json!({"rank_by": ["id", "asc"], "group_by": ["n"]}),
            json!({"aggregate_by": {"s": ["Sum", "n"]}}),
            json!({"queries": [], "rerank_by": ["Rrf"]}),
            json!({}),
            json!({"rank_by": ["id", "asc"], "filters": ["n", "Glob", "x"]}),
        ] {
            assert_eq!(run(&ns, &q).unwrap_err().status.as_u16(), 400, "{q}");
        }
    }

    #[test]
    fn ranking_mixed_kinds_is_a_total_order() {
        let docs: Vec<Doc> = (0..40)
            .map(|i| {
                let v = match i % 4 {
                    0 => json!(i),
                    1 => json!(format!("s{i}")),
                    2 => json!(i % 3 == 0),
                    _ => json!([i]),
                };
                json!({"id": i, "v": v}).as_object().unwrap().clone()
            })
            .chain(std::iter::once(
                json!({"id": 99}).as_object().unwrap().clone(),
            ))
            .collect();
        let mut hits: Vec<&Doc> = docs.iter().collect();
        rank_rows(&mut hits, &json!(["v", "asc"]));
        let kinds: Vec<u8> = hits
            .iter()
            .map(|d| kind(d.get("v").unwrap_or(&Value::Null)))
            .collect();
        assert!(kinds.is_sorted(), "{kinds:?}");
        assert_eq!(
            hits[0]["id"], 99,
            "a missing attribute ranks as null, first"
        );
        assert_eq!(hits[1]["v"], json!(false));
    }
}
