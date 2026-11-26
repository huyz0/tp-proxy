use std::collections::BTreeMap;

use proptest::prelude::*;
use serde_json::{Value, json};

use super::*;

fn write(body: &str) -> Shaped {
    reshape(Route::Write, body.as_bytes(), None).unwrap()
}

fn text(s: &Shaped) -> &str {
    std::str::from_utf8(&s.body).unwrap()
}

const K1: &str = r#"{"mode":"customer-managed","key_name":"arn:aws:kms:local:000000000000:key/acme","encryption_context":{"tenant":"acme"}}"#;

/// P10-AC2: the source's key never leaves the replayer; every
/// `encryption` and `dest_encryption` member goes, wherever it sits.
#[test]
fn p10_ac2_every_injected_encryption_member_is_removed() {
    let cases = [
        (
            format!(r#"{{"encryption":{K1},"upsert_rows":[{{"id":1}}]}}"#),
            r#"{"upsert_rows":[{"id":1}]}"#,
        ),
        (
            format!(r#"{{"upsert_rows":[],"encryption":{K1}}}"#),
            r#"{"upsert_rows":[]}"#,
        ),
        (
            format!(r#"{{"a":1,"encryption":{K1},"b":2}}"#),
            r#"{"a":1,"b":2}"#,
        ),
        (format!(r#"{{"encryption":{K1}}}"#), "{}"),
        (
            format!(r#"{{"dest_encryption":{K1},"x":1,"encryption":{K1}}}"#),
            r#"{"x":1}"#,
        ),
        (format!(r#"{{"encryption":{K1},"x":1}}"#), r#"{"x":1}"#),
        (
            format!(" \n{{ \"encryption\" : {K1} ,\n \"x\" : [1, 2] }} \n"),
            " \n{\"x\" : [1, 2] } \n",
        ),
    ];
    for (body, want) in cases {
        let s = write(&body);
        assert_eq!(text(&s), want, "{body}");
        assert!(!text(&s).contains("key/acme"));
        assert!(!s.depends_on_source && s.conditional.is_empty());
    }
}

#[test]
fn a_body_without_encryption_is_unchanged_byte_for_byte() {
    for body in [
        "{}",
        " { } ",
        r#"{"upsert_rows":[{"id":1,"vector":[0.1000000000000000055511151231257827,1e-7]}],"distance_metric":"cosine_distance"}"#,
        "{\"upsert_columns\" :\t{\"id\":[1,2]}\n}",
    ] {
        assert_eq!(text(&write(body)), body);
    }
}

#[test]
fn routes_without_a_scanned_body_pass_through() {
    for route in [
        Route::DeleteNamespace,
        Route::UpdateSchema,
        Route::PatchMetadata,
    ] {
        let s = reshape(route, b"not json", None).unwrap();
        assert_eq!(s.body, b"not json");
        assert!(!s.depends_on_source);
    }
}

#[test]
fn invalid_write_bodies_are_refused() {
    for body in ["", "[]", "{", r#"{"a":1}x"#, "nope"] {
        assert!(
            matches!(
                reshape(Route::Write, body.as_bytes(), None),
                Err(BodyError::Invalid(_))
            ),
            "{body}"
        );
    }
}

#[test]
fn copies_and_branches_depend_on_the_source() {
    for body in [
        r#"{"copy_from_namespace":"t_acme__base"}"#,
        r#"{"copy_from_namespace":{"source_namespace":"t_acme__base"}}"#,
        r#"{"branch_from_namespace":"t_acme__base","upsert_rows":[]}"#,
        r#"{"source_namespace":"t_acme__base"}"#,
    ] {
        let s = write(body);
        assert!(s.depends_on_source, "{body}");
        assert_eq!(text(&s), body, "left as captured without the opt-in");
    }
    assert!(!write(r#"{"copy_from_namespace":null}"#).depends_on_source);
    let a = reshape(
        Route::AsyncCopy,
        br#"{"source_namespace":"t_acme__a"}"#,
        None,
    )
    .unwrap();
    assert!(a.depends_on_source);
}

#[test]
fn an_opted_in_copy_maps_its_source_to_the_targets_name() {
    let map = BTreeMap::from([(
        PhysicalNamespace::parse("t_acme__base").unwrap(),
        LogicalNamespace::parse("base").unwrap(),
    )]);
    let cases = [
        (
            r#"{"copy_from_namespace":"t_acme__base","upsert_rows":[]}"#,
            r#"{"copy_from_namespace":"base","upsert_rows":[]}"#,
        ),
        (
            r#"{"branch_from_namespace":"t_acme__base"}"#,
            r#"{"branch_from_namespace":"base"}"#,
        ),
        (
            r#"{"copy_from_namespace":{"source_namespace":"t_acme__base"}}"#,
            r#"{"copy_from_namespace":{"source_namespace":"base"}}"#,
        ),
    ];
    for (body, want) in cases {
        let s = reshape(Route::Write, body.as_bytes(), Some(&map)).unwrap();
        assert_eq!(text(&s), want);
    }
    let a = reshape(
        Route::AsyncCopy,
        format!(
            r#"{{"dest_encryption":{K1},"source_namespace":"t_acme__base","source_region":"b"}}"#
        )
        .as_bytes(),
        Some(&map),
    )
    .unwrap();
    assert_eq!(
        text(&a),
        r#"{"source_namespace":"base","source_region":"b"}"#
    );
    for (body, unmapped) in [
        (r#"{"copy_from_namespace":"t_other__x"}"#, true),
        (r#"{"copy_from_namespace":"Not Valid"}"#, true),
        (r#"{"copy_from_namespace":{"x":1}}"#, false),
        (r#"{"copy_from_namespace":7}"#, false),
    ] {
        let e = reshape(Route::Write, body.as_bytes(), Some(&map)).unwrap_err();
        assert_eq!(
            matches!(e, BodyError::UnmappedSource(_)),
            unmapped,
            "{body}: {e}"
        );
    }
}

#[test]
fn conditional_members_are_named_in_a_fixed_order() {
    let s = write(
        r#"{"delete_by_filter":["a","Eq",1],"upsert_rows":[],"upsert_condition":["v","Lt",2],"patch_condition":null}"#,
    );
    assert_eq!(s.conditional, ["upsert_condition", "delete_by_filter"]);
    assert!(format!("{s:?}").contains("len"));
    assert!(!format!("{s:?}").contains("upsert_rows"));
}

fn member_key() -> impl Strategy<Value = &'static str> {
    prop::sample::select(vec!["a", "b", "upsert_rows", "vectors", "z9"])
}

fn scalar() -> impl Strategy<Value = Value> {
    prop_oneof![
        any::<i64>().prop_map(Value::from),
        any::<bool>().prop_map(Value::from),
        "[a-z ]{0,8}".prop_map(Value::from),
        Just(json!([1.5, -2e-3, {"k": null}])),
    ]
}

fn ws() -> impl Strategy<Value = &'static str> {
    prop::sample::select(vec!["", " ", "\n", "\t ", "  \r\n"])
}

proptest! {
    /// Removing `encryption` keeps every other member's text byte for byte,
    /// whatever the whitespace and where the injected members sit.
    #[test]
    fn reshape_keeps_every_other_member_exactly(
        keys in prop::collection::btree_set(member_key(), 0..5),
        values in prop::collection::vec(scalar(), 5),
        enc_at in prop::collection::vec(0usize..6, 0..3),
        spaces in prop::collection::vec(ws(), 24),
    ) {
        let mut members: Vec<String> = keys
            .iter()
            .zip(&values)
            .map(|(k, v)| format!("\"{k}\"{}:{}{v}", spaces[0], spaces[1]))
            .collect();
        let kept = members.clone();
        for (n, at) in enc_at.iter().enumerate() {
            let at = (*at).min(members.len());
            let name = if n % 2 == 0 { "encryption" } else { "dest_encryption" };
            members.insert(at, format!("\"{name}\"{}:{K1}", spaces[2 + n]));
        }
        let mut body = format!("{}{{", spaces[6]);
        for (i, m) in members.iter().enumerate() {
            if i > 0 {
                body.push_str(spaces[7 + i % 10]);
                body.push(',');
            }
            body.push_str(spaces[17 + i % 6]);
            body.push_str(m);
        }
        body.push_str(spaces[23]);
        body.push('}');
        let s = reshape(Route::Write, body.as_bytes(), None).unwrap();
        let out = std::str::from_utf8(&s.body).unwrap();
        prop_assert!(!out.contains("customer-managed"), "{}", out);
        for m in &kept {
            prop_assert!(out.contains(m.as_str()), "{} lost {}", out, m);
        }
        let want: Value = serde_json::from_str(&format!("{{{}}}", kept.join(","))).unwrap();
        let got: Value = serde_json::from_str(out).unwrap();
        prop_assert_eq!(got, want);
        if enc_at.is_empty() {
            prop_assert_eq!(out, body.as_str());
        }
    }
}

#[test]
fn sources_are_named_once_in_order_and_null_names_none() {
    let body = br#"{"copy_from_namespace":"a","branch_from_namespace":{"source_namespace":"b"},"source_namespace":"a","x":1}"#;
    assert_eq!(sources(Route::Write, body).unwrap(), ["a", "b"]);
    assert!(
        sources(Route::Write, br#"{"copy_from_namespace":null}"#)
            .unwrap()
            .is_empty()
    );
    assert!(sources(Route::DeleteNamespace, b"").unwrap().is_empty());
    for bad in [
        &br#"{"copy_from_namespace":1}"#[..],
        br#"{"branch_from_namespace":{"x":"y"}}"#,
        b"[",
    ] {
        assert!(sources(Route::Write, bad).is_err());
    }
}
