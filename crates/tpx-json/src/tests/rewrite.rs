//! Plan task P04.4 (spec P04.1): rewriting copy and branch sources.

use tpx_core::{LogicalNamespaceRef, PhysicalNamespace};

use super::{every_split, rules};
use crate::{REWRITE_VALUE_CAP, ScanError, Scanner};

type Map = fn(&str, LogicalNamespaceRef<'_>) -> Option<PhysicalNamespace>;

/// Tenant `acme`: every name but `other` maps under `t_acme__`.
fn acme(_: &str, l: LogicalNamespaceRef<'_>) -> Option<PhysicalNamespace> {
    if l.as_str() == "other" {
        return None;
    }
    PhysicalNamespace::parse(&format!("t_acme__{}", l.as_str())).ok()
}

fn scanner() -> Scanner<Map> {
    Scanner::with(rules(), None, acme as Map)
}

fn scan(body: &str) -> Result<String, ScanError> {
    every_split(body.as_bytes(), scanner).map(|(out, _)| String::from_utf8(out).unwrap())
}

/// P04-AC5: the source is mapped and `source_api_key` dropped.
#[test]
fn p04_ac5_copy_source_object_is_mapped_and_its_api_key_dropped() {
    let out =
        scan(r#"{"copy_from_namespace":{"source_namespace":"a","source_api_key":"k"}}"#).unwrap();
    assert_eq!(
        out,
        r#"{"copy_from_namespace":{"source_namespace":"t_acme__a"}}"#
    );
}

#[test]
fn string_sources_and_branches_are_mapped_in_place() {
    assert_eq!(
        scan(r#"{ "upsert_rows":[{"copy_from_namespace":"x"}], "copy_from_namespace" : "orders" ,"z":1}"#).unwrap(),
        r#"{ "upsert_rows":[{"copy_from_namespace":"x"}], "copy_from_namespace" : "t_acme__orders" ,"z":1}"#
    );
    assert_eq!(
        scan(r#"{"branch_from_namespace":"b"}"#).unwrap(),
        r#"{"branch_from_namespace":"t_acme__b"}"#
    );
    assert_eq!(
        scan(r#"{"copy_from_namespace":"a","branch_from_namespace":null}"#).unwrap(),
        r#"{"copy_from_namespace":"t_acme__a","branch_from_namespace":null}"#
    );
}

#[test]
fn every_occurrence_is_mapped_and_events_still_fire() {
    let body = r#"{"copy_from_namespace":"a","copy_from_namespace":{"source_namespace":"b"}}"#;
    let (out, keys) = every_split(body.as_bytes(), scanner).unwrap();
    assert_eq!(
        String::from_utf8(out).unwrap(),
        r#"{"copy_from_namespace":"t_acme__a","copy_from_namespace":{"source_namespace":"t_acme__b"}}"#
    );
    assert_eq!(keys.len(), 2);
}

#[test]
fn refused_or_invalid_sources_stop_the_body() {
    let refused = ScanError::SourceNotPermitted {
        key: "copy_from_namespace".into(),
    };
    assert_eq!(
        scan(r#"{"copy_from_namespace":"other"}"#),
        Err(refused.clone())
    );
    assert_eq!(scan(r#"{"copy_from_namespace":"../x"}"#), Err(refused));
    let mut nothing = Scanner::new(rules());
    assert!(matches!(
        super::run(&mut nothing, &[br#"{"branch_from_namespace":"a"}"#]),
        Err(ScanError::SourceNotPermitted { .. })
    ));
    for bad in [
        r#"{"copy_from_namespace":1}"#,
        r#"{"copy_from_namespace":["a"]}"#,
        r#"{"copy_from_namespace":{"source_namespace":"a",}}"#,
    ] {
        assert!(
            matches!(scan(bad), Err(ScanError::InvalidBody { .. })),
            "{bad}"
        );
    }
}

#[test]
fn a_source_over_the_cap_is_refused_without_buffering_it() {
    let pad = " ".repeat(REWRITE_VALUE_CAP);
    let body = format!(r#"{{"copy_from_namespace":{{"source_namespace":"a",{pad}"x":1}}}}"#);
    let mut s = scanner();
    let got = super::run(&mut s, &[body.as_bytes()]);
    assert_eq!(
        got.unwrap_err(),
        ScanError::ValueTooLarge {
            key: "copy_from_namespace".into(),
            cap: REWRITE_VALUE_CAP
        }
    );
    let mut s = scanner();
    let (head, tail) = body.split_at(body.len() / 2);
    s.feed(head.as_bytes()).unwrap();
    assert!(matches!(
        s.feed(tail.as_bytes()),
        Err(ScanError::ValueTooLarge { .. })
    ));
}

#[test]
fn the_held_value_is_forwarded_only_once_rewritten() {
    let mut s = scanner();
    assert_eq!(
        s.feed(br#"{"copy_from_namespace":{"source_na"#)
            .unwrap()
            .bytes(),
        br#"{"copy_from_namespace":"#
    );
    assert_eq!(s.feed(br#"mespace":"#).unwrap().bytes(), b"");
    assert_eq!(
        s.feed(br#""a"},"x":1}"#).unwrap().bytes(),
        br#"{"source_namespace":"t_acme__a"},"x":1}"#
    );
    s.finish().unwrap();
}

#[test]
fn debug_output_never_shows_a_held_api_key() {
    let mut s = scanner();
    s.feed(br#"{"copy_from_namespace":{"source_api_key":"tpuf_SECRET","#)
        .unwrap();
    let shown = format!("{s:?}");
    assert!(!shown.contains("tpuf_SECRET"), "{shown}");
    assert!(shown.contains("holding"), "{shown}");
}
