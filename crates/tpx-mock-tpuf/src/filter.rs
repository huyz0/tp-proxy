//! The subset of turbopuffer's filter language the mock evaluates:
//! comparisons on any attribute and `And`, `Or`, `Not`. Anything else is
//! refused as `mock_unsupported` rather than guessed at.

use std::cmp::Ordering;

use serde_json::Value;

use crate::error::ApiError;
use crate::store::Doc;

/// Whether `doc` passes filter `f`.
///
/// # Errors
///
/// A malformed filter, or an operator the mock does not model.
pub fn matches(doc: &Doc, f: &Value) -> Result<bool, ApiError> {
    let Some(parts) = f.as_array() else {
        return Err(ApiError::bad_request(format!("invalid filter {f}")));
    };
    match parts.as_slice() {
        [Value::String(op), Value::Array(subs)] if op == "And" || op == "Or" => {
            let mut results = subs.iter().map(|s| matches(doc, s));
            if op == "And" {
                results.try_fold(true, |acc, r| r.map(|b| acc && b))
            } else {
                results.try_fold(false, |acc, r| r.map(|b| acc || b))
            }
        }
        [Value::String(op), sub] if op == "Not" => Ok(!matches(doc, sub)?),
        [Value::String(attr), Value::String(op), operand] => {
            compare(doc.get(attr).unwrap_or(&Value::Null), op, operand)
        }
        _ => Err(ApiError::bad_request(format!("invalid filter {f}"))),
    }
}

fn compare(value: &Value, op: &str, operand: &Value) -> Result<bool, ApiError> {
    let ord = || order(value, operand);
    let list = || {
        operand
            .as_array()
            .ok_or_else(|| ApiError::bad_request(format!("{op} needs an array")))
    };
    Ok(match op {
        "Eq" => value == operand,
        "NotEq" => value != operand,
        "In" => list()?.contains(value),
        "NotIn" => !list()?.contains(value),
        "Lt" => ord() == Some(Ordering::Less),
        "Lte" => matches!(ord(), Some(Ordering::Less | Ordering::Equal)),
        "Gt" => ord() == Some(Ordering::Greater),
        "Gte" => matches!(ord(), Some(Ordering::Greater | Ordering::Equal)),
        "Contains" => value.as_array().is_some_and(|a| a.contains(operand)),
        "NotContains" => !value.as_array().is_some_and(|a| a.contains(operand)),
        _ => return Err(ApiError::unsupported(&format!("filter operator {op}"))),
    })
}

/// Order two scalar values of the same kind; `None` for mixed or
/// unorderable kinds. Missing values (`null`) sort first in rankings.
#[must_use]
pub fn order(a: &Value, b: &Value) -> Option<Ordering> {
    match (a, b) {
        (Value::Number(x), Value::Number(y)) => match (x.as_u64(), y.as_u64()) {
            (Some(x), Some(y)) => Some(x.cmp(&y)),
            _ => x.as_f64()?.partial_cmp(&y.as_f64()?),
        },
        (Value::String(x), Value::String(y)) => Some(x.cmp(y)),
        (Value::Bool(x), Value::Bool(y)) => Some(x.cmp(y)),
        (Value::Null, Value::Null) => Some(Ordering::Equal),
        (Value::Null, _) => Some(Ordering::Less),
        (_, Value::Null) => Some(Ordering::Greater),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn doc() -> Doc {
        json!({"id": 1, "n": 5, "f": 2.5, "s": "b", "tags": ["x", "y"], "ok": true})
            .as_object()
            .unwrap()
            .clone()
    }

    fn m(f: &Value) -> bool {
        matches(&doc(), f).unwrap()
    }

    #[test]
    fn comparisons() {
        assert!(m(&json!(["n", "Eq", 5])));
        assert!(m(&json!(["n", "NotEq", 6])));
        assert!(m(&json!(["missing", "Eq", null])));
        assert!(m(&json!(["s", "In", ["a", "b"]])));
        assert!(m(&json!(["s", "NotIn", ["c"]])));
        assert!(m(&json!(["n", "Lt", 6])) && !m(&json!(["n", "Lt", 5])));
        assert!(m(&json!(["n", "Lte", 5])) && m(&json!(["f", "Gt", 2])));
        assert!(m(&json!(["s", "Gte", "b"])) && !m(&json!(["s", "Gt", 1])));
        assert!(m(&json!(["tags", "Contains", "x"])));
        assert!(m(&json!(["tags", "NotContains", "z"])));
        assert!(m(&json!(["ok", "Eq", true])));
    }

    #[test]
    fn combinators() {
        assert!(m(&json!(["And", [["n", "Eq", 5], ["s", "Eq", "b"]]])));
        assert!(!m(&json!(["And", [["n", "Eq", 5], ["s", "Eq", "c"]]])));
        assert!(m(&json!(["Or", [["n", "Eq", 4], ["s", "Eq", "b"]]])));
        assert!(m(&json!(["Not", ["n", "Eq", 4]])));
    }

    #[test]
    fn malformed_and_unmodelled_filters_are_errors() {
        for f in [
            json!("x"),
            json!(["n"]),
            json!(["n", "In", 1]),
            json!([1, 2, 3]),
        ] {
            assert_eq!(matches(&doc(), &f).unwrap_err().status.as_u16(), 400, "{f}");
        }
        let e = matches(&doc(), &json!(["s", "Glob", "*"])).unwrap_err();
        assert!(e.message.starts_with("mock_unsupported"), "{}", e.message);
        assert!(matches(&doc(), &json!(["And", [["s", "Glob", "*"]]])).is_err());
    }

    #[test]
    fn ordering_handles_kinds() {
        assert_eq!(order(&json!(1), &json!(2)), Some(Ordering::Less));
        assert_eq!(order(&json!(-1), &json!(0.5)), Some(Ordering::Less));
        assert_eq!(order(&json!(false), &json!(true)), Some(Ordering::Less));
        assert_eq!(order(&json!(null), &json!(null)), Some(Ordering::Equal));
        assert_eq!(order(&json!(null), &json!(1)), Some(Ordering::Less));
        assert_eq!(order(&json!(1), &json!(null)), Some(Ordering::Greater));
        assert_eq!(order(&json!(1), &json!("a")), None);
    }
}
