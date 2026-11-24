//! Plan task P04.3 (spec P04.1): inserting a member after the opening brace.

use super::{every_split, rules};
use crate::{NoSources, ScanError, Scanner};

const ENC: &str = r#""encryption":{"mode":"customer-managed","key_name":"projects/p/keys/k"}"#;

fn inserting() -> Scanner {
    Scanner::with(rules(), Some(ENC.as_bytes().into()), NoSources)
}

fn scan(body: &str) -> String {
    String::from_utf8(every_split(body.as_bytes(), inserting).unwrap().0).unwrap()
}

/// P04-AC2: the insertion is the first key and everything else is unchanged.
#[test]
fn p04_ac2_the_insertion_becomes_the_first_key() {
    let body =
        r#"{"upsert_rows":[{"id":1,"vector":[0.1,0.2]}],"distance_metric":"cosine_distance"}"#;
    let out = scan(body);
    assert_eq!(out, format!("{{{ENC},{}", &body[1..]));
    let v: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(v["encryption"]["key_name"], "projects/p/keys/k");
    assert_eq!(v["upsert_rows"][0]["vector"][1], 0.2);
}

/// P04-AC3: an empty object gets the insertion with no comma.
#[test]
fn p04_ac3_an_empty_object_gets_the_insertion_without_a_comma() {
    assert_eq!(scan("{}"), format!("{{{ENC}}}"));
    assert_eq!(scan(" {\n}\n"), format!(" {{\n{ENC}}}\n"));
}

#[test]
fn leading_whitespace_stays_before_the_insertion() {
    let out = scan("\r\n {  \t\"deletes\":[1]}");
    assert_eq!(out, format!("\r\n {{  \t{ENC},\"deletes\":[1]}}"));
    serde_json::from_str::<serde_json::Value>(&out).unwrap();
}

#[test]
fn only_the_chunk_holding_the_insertion_is_copied() {
    let mut s = inserting();
    assert!(s.feed(b" ").unwrap().is_unchanged());
    assert!(s.feed(b"{ ").unwrap().is_unchanged());
    let o = s.feed(b"\"a\":[1,").unwrap();
    assert!(!o.is_unchanged());
    assert_eq!(o.bytes(), format!("{ENC},\"a\":[1,").as_bytes());
    assert!(s.feed(b"2]}").unwrap().is_unchanged());
    s.finish().unwrap();
}

#[test]
fn an_insertion_never_rescues_a_bad_body() {
    for body in [&b"[]"[..], b"{,}", b"{\"encryption\":1}"] {
        assert!(every_split(body, inserting).is_err());
    }
    assert!(matches!(
        every_split(b"{\"a\":1", inserting),
        Err(ScanError::InvalidBody { .. })
    ));
}

#[test]
fn an_empty_insertion_inserts_nothing() {
    let body = br#"{"a":1}"#;
    let mut s = Scanner::with(rules(), Some(Box::new([])), NoSources);
    assert_eq!(super::run(&mut s, &[body]).unwrap().0, body);
}

#[test]
fn debug_output_never_shows_the_inserted_key_name() {
    let mut s = inserting();
    assert!(!format!("{s:?}").contains("projects/p/keys/k"));
    let o = s.feed(b"{\"a\":1}").unwrap();
    let shown = format!("{o:?}");
    assert!(!shown.contains("projects/p/keys/k"), "{shown}");
    assert!(shown.contains("len"), "{shown}");
}
