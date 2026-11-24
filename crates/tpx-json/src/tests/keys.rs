//! Plan task P04.2 (spec P04.1): top-level key events and forbidden keys.

use std::sync::Arc;

use super::{every_split, rules, run};
use crate::{Rules, ScanError, Scanner, Span};

fn names(body: &str) -> Vec<String> {
    every_split(body.as_bytes(), || Scanner::new(Arc::new(Rules::default())))
        .unwrap()
        .1
        .into_iter()
        .map(|(n, _)| n)
        .collect()
}

#[test]
fn every_top_level_key_is_reported_with_its_value_span() {
    let body = r#"{"a":1, "b" : [2,{"x":3}],"c":"s","d":{},"e":true}"#;
    let (_, keys) = every_split(body.as_bytes(), || Scanner::new(rules())).unwrap();
    let spans: Vec<(&str, &str)> = keys
        .iter()
        .map(|(n, Span { start, end })| {
            let (s, e) = (
                usize::try_from(*start).unwrap(),
                usize::try_from(*end).unwrap(),
            );
            (n.as_str(), &body[s..e])
        })
        .collect();
    assert_eq!(
        spans,
        [
            ("a", "1"),
            ("b", "[2,{\"x\":3}]"),
            ("c", "\"s\""),
            ("d", "{}"),
            ("e", "true")
        ]
    );
}

#[test]
fn keys_are_reported_unescaped() {
    assert_eq!(
        names(r#"{"a\"b":1,"c\\":2,"A":3,"😀":4,"名":5}"#),
        ["a\"b", "c\\", "A", "😀", "名"]
    );
}

/// P04-AC6: braces, quotes and key-like text inside strings or nested
/// objects fire no key event.
#[test]
fn p04_ac6_nothing_nested_or_quoted_looks_like_a_top_level_key() {
    assert_eq!(
        names(
            r#"{"a":{"encryption":{"b":"}"}},"c":"\"encryption\":1,\"x\":{","d":["{\"y\":2}",{"z":[]}]}"#
        ),
        ["a", "c", "d"]
    );
    let (out, _) = every_split(
        br#"{"rows":[{"encryption":"attr"}],"s":"\"encryption\":{}"}"#,
        || Scanner::new(rules()),
    )
    .unwrap();
    assert!(out.starts_with(b"{\"rows\""));
}

/// P04-AC4: a forbidden key at the end of the body is reported when the
/// scanner reaches it, after the chunks before it were forwarded.
#[test]
fn p04_ac4_a_late_forbidden_key_is_reported_after_earlier_chunks_went_out() {
    for key in ["encryption", "encr\\u0079ption"] {
        let head = br#"{"upsert_rows":[{"id":1,"vector":[0.1,0.2]}],"#;
        let tail = format!(r#""{key}":{{"mode":"customer-managed","key_name":"evil"}}}}"#);
        let mut s = Scanner::new(rules());
        let first = s.feed(head).unwrap();
        assert_eq!(first.bytes(), head, "forwarded before the key arrived");
        let err = s.feed(tail.as_bytes()).unwrap_err();
        assert_eq!(
            err,
            ScanError::ForbiddenKey {
                key: "encryption".into()
            }
        );
        assert_eq!(err.code(), tpx_core::ErrorCode::EncryptionIsManaged);
        let body = [&head[..], tail.as_bytes()].concat();
        assert_eq!(
            every_split(&body, || Scanner::new(rules())).unwrap_err(),
            err
        );
    }
}

#[test]
fn a_forbidden_key_is_refused_before_its_value_is_read() {
    let mut s = Scanner::new(rules());
    assert!(matches!(
        run(&mut s, &[b"{\"encryption\":"]),
        Err(ScanError::ForbiddenKey { .. })
    ));
}
