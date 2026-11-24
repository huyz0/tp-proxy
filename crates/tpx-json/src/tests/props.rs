//! Property tests: random objects, random splits.

use proptest::prelude::*;
use serde_json::{Map, Value};

use super::{rules, run};
use crate::{NoSources, Scanner};

fn json() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        any::<i64>().prop_map(Value::from),
        any::<f64>()
            .prop_filter("finite", |f| f.is_finite())
            .prop_map(Value::from),
        "\\PC{0,12}".prop_map(Value::String),
        "[\"\\\\{}\\[\\]:,a-z ]{0,8}".prop_map(Value::String),
    ];
    leaf.prop_recursive(5, 48, 6, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..6).prop_map(Value::Array),
            prop::collection::btree_map("\\PC{0,8}", inner, 0..6)
                .prop_map(|m| Value::Object(m.into_iter().collect())),
        ]
    })
}

fn object() -> impl Strategy<Value = Map<String, Value>> {
    prop::collection::btree_map("[a-z\"\\\\{}é]{0,10}", json(), 0..6)
        .prop_map(|m| m.into_iter().filter(|(k, _)| k != "encryption").collect())
}

fn chunked(body: &[u8], cuts: &[usize]) -> Vec<Vec<u8>> {
    let mut cuts: Vec<usize> = cuts.iter().map(|c| c % (body.len() + 1)).collect();
    cuts.sort_unstable();
    let mut out = Vec::new();
    let mut at = 0;
    for c in cuts {
        out.push(body[at..c].to_vec());
        at = c;
    }
    out.push(body[at..].to_vec());
    out
}

proptest! {
    #[test]
    fn any_object_at_any_splits_passes_through_and_reports_its_keys(
        obj in object(),
        pretty in any::<bool>(),
        cuts in prop::collection::vec(any::<usize>(), 0..8),
    ) {
        let v = Value::Object(obj.clone());
        let body = if pretty { serde_json::to_vec_pretty(&v) } else { serde_json::to_vec(&v) }.unwrap();
        let chunks = chunked(&body, &cuts);
        let refs: Vec<&[u8]> = chunks.iter().map(Vec::as_slice).collect();
        let (out, keys) = run(&mut Scanner::new(rules()), &refs).unwrap();
        prop_assert!(!obj.contains_key("copy_from_namespace"));
        prop_assert_eq!(&out, &body);
        let mut got: Vec<String> = keys.into_iter().map(|(k, _)| k).collect();
        got.sort();
        let want: Vec<String> = obj.keys().cloned().collect();
        prop_assert_eq!(got, want);

        let ins = br#""encryption":{"mode":"customer-managed","key_name":"k"}"#;
        let (out, _) = run(&mut Scanner::with(rules(), Some(ins.to_vec().into()), NoSources), &refs).unwrap();
        let parsed: Value = serde_json::from_slice(&out).unwrap();
        let Value::Object(mut want) = serde_json::from_slice(&body).unwrap() else { unreachable!() };
        want.insert("encryption".into(), serde_json::from_slice(&ins[13..]).unwrap());
        prop_assert_eq!(parsed, Value::Object(want));
    }

    #[test]
    fn arbitrary_bytes_never_panic(body in prop::collection::vec(any::<u8>(), 0..64), cut in any::<usize>()) {
        let chunks = chunked(&body, &[cut]);
        let refs: Vec<&[u8]> = chunks.iter().map(Vec::as_slice).collect();
        let _ = run(&mut Scanner::new(rules()), &refs);
    }
}
