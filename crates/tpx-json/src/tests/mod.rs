//! Scanner tests: a corpus of bodies, each fed at every split point.

mod insert;
mod keys;
mod lexer;
mod props;
mod rewrite;
mod suspend;

use std::sync::Arc;

use crate::{Rules, ScanError, Scanner, SourceMap, Span};

/// What a whole body produced: the forwarded bytes and the key events.
pub(super) type Scanned = (Vec<u8>, Vec<(String, Span)>);

/// Valid bodies that exercise every lexical state.
pub(super) const VALID: &[&str] = &[
    "{}",
    " \n{ \t}\r\n",
    r#"{"upsert_rows":[{"id":1,"vector":[0.1,-2.5e-3,3E+2],"text":"a \"quoted\" {brace} [bracket] \\ back"}],"distance_metric":"cosine_distance"}"#,
    r#"{"patch_columns":{"id":[1,2],"x":[null,true,false]},"deletes":[3,"4"],"upsert_condition":["Ref",null]}"#,
    r#"{"a":{"encryption":{"b":"}"}},"c":"\"encryption\":1","d":["{\"encryption\":2}"]}"#,
    r#"{"名前":"值","emoji":"😀","esc":"\u00e9\ud83d\ude00\\\/\b\f\n\r\t"}"#,
    r#"{"n":-0,"f":1.5e10,"g":0.25E-2,"t":true,"z":null,"s":"","i":1234567890}"#,
    r#"{"a\"b":1,"c\\":2,"\u0041":3,"\ud83d\ude00":4}"#,
    "{\n  \"copy_from_namespace\": \"a\",\n  \"upsert_rows\": [ ]\n}\n",
    r#"{"y":"Y_y","Y":[{"_":"y"}],"del":"\u007f"}"#,
];

/// Bodies that are not one well-formed object.
pub(super) const INVALID: &[&[u8]] = &[
    b"",
    b"   ",
    b"[]",
    b"\"x\"",
    b"1",
    b"null",
    b"{",
    b"{\"a\"}",
    b"{\"a\":}",
    b"{\"a\":1,}",
    b"{,}",
    b"{\"a\":1 \"b\":2}",
    b"{\"a\":[}",
    b"{\"a\":[1]]}",
    b"{\"a\":{]}",
    b"{\"a\":\"x}",
    b"{\"a\":01}",
    b"{\"a\":tru}",
    b"{\"a\":nulL}",
    b"{\"a\":1}x",
    b"{\"a\":1}{}",
    b"{a:1}",
    b"{'a':1}",
    b"{\"a\x01\":1}",
    b"{\"\\ud800\":1}",
    b"{\"\\q\":1}",
    b"{\"\xff\":1}",
    b"\xef\xbb\xbf{}",
    b"{\"a\":-}",
    b"{\"a\" 1}",
    b"{\"a\":1.}",
    b"{\"a\":+1}",
    b"{\"a\":[\"x]}",
    b"{\"a\":\"\\",
    b"{\"a\":{\"b\":1}",
];

/// The turbopuffer write rules, shared.
pub(super) fn rules() -> Arc<Rules> {
    Arc::new(Rules::turbopuffer_write())
}

/// Feed `chunks` and finish.
pub(super) fn run<M: SourceMap>(
    s: &mut Scanner<M>,
    chunks: &[&[u8]],
) -> Result<Scanned, ScanError> {
    let mut out = Vec::new();
    let mut keys = Vec::new();
    for c in chunks {
        let o = s.feed(c)?;
        if o.is_unchanged() {
            assert_eq!(o.bytes().as_ptr(), c.as_ptr(), "unchanged means borrowed");
        }
        out.extend_from_slice(o.bytes());
        keys.extend(o.keys().map(|k| (k.name.to_owned(), k.value)));
    }
    s.finish()?;
    Ok((out, keys))
}

/// `body` as one chunk, as two chunks split at every index, and as one
/// chunk per byte.
pub(super) fn splits(body: &[u8]) -> Vec<Vec<&[u8]>> {
    let mut all = vec![vec![body]];
    for i in 0..=body.len() {
        all.push(vec![&body[..i], &body[i..]]);
    }
    all.push(body.chunks(1).collect());
    all
}

/// Run `make()`'s scanner over every split of `body`, require every split to
/// agree, and return the result.
pub(super) fn every_split<M: SourceMap>(
    body: &[u8],
    make: impl Fn() -> Scanner<M>,
) -> Result<Scanned, ScanError> {
    let first = run(&mut make(), &[body]);
    for chunks in splits(body) {
        let got = run(&mut make(), &chunks);
        match (&first, &got) {
            (Ok(a), Ok(b)) => assert_eq!(
                a,
                b,
                "split {:?}",
                chunks.iter().map(|c| c.len()).collect::<Vec<_>>()
            ),
            (Err(a), Err(b)) => assert_eq!(
                std::mem::discriminant(a),
                std::mem::discriminant(b),
                "split {:?}",
                chunks.iter().map(|c| c.len()).collect::<Vec<_>>()
            ),
            _ => panic!(
                "splits disagree on {:?}: {first:?} vs {got:?}",
                String::from_utf8_lossy(body)
            ),
        }
    }
    first
}
