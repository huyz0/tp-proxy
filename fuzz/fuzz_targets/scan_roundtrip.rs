//! Bodies serde_json accepts as an object, any chunking: the scanner accepts
//! them, forwards them unchanged with no rules, inserts exactly the member
//! when asked, reports exactly the top-level keys serde_json sees, and
//! refuses a top-level `encryption`.

#![no_main]

use std::collections::BTreeSet;
use std::sync::Arc;

use libfuzzer_sys::fuzz_target;
use serde_json::{Map, Value};
use tpx_json::{KEY_CAP, NoSources, Rules, ScanError, Scanner};

#[path = "common.rs"]
mod common;

const INSERT: &[u8] = br#""encryption":{"mode":"customer-managed","key_name":"k"}"#;

fn scan(s: &mut Scanner, chunks: &[&[u8]]) -> Result<(Vec<u8>, BTreeSet<String>), ScanError> {
    let mut out = Vec::new();
    let mut keys = BTreeSet::new();
    for c in chunks {
        let o = s.feed(c)?;
        out.extend_from_slice(o.bytes());
        keys.extend(o.keys().map(|k| k.name.to_owned()));
    }
    s.finish()?;
    Ok((out, keys))
}

fuzz_target!(|data: &[u8]| {
    let (chunks, body) = common::chunks(data);
    let Ok(Value::Object(obj)) = serde_json::from_slice::<Value>(body) else {
        return;
    };

    // No rules: byte for byte, and the same keys. The one refusal a valid
    // object may meet is a top-level key over the cap.
    let (out, keys) = match scan(&mut Scanner::new(Arc::new(Rules::default())), &chunks) {
        Ok(r) => r,
        Err(ScanError::InvalidBody {
            reason: "top-level key is too long",
            ..
        }) if body.len() > KEY_CAP => return,
        Err(e) => panic!("refused a valid object: {e}"),
    };
    assert_eq!(out, body);
    assert_eq!(keys, obj.keys().cloned().collect::<BTreeSet<_>>());

    // Forbid `encryption` and insert ours: refused exactly when the client
    // sent one; otherwise the insertion is the only change.
    let rules = Arc::new(Rules::new(&["encryption"], &[]));
    let got = scan(
        &mut Scanner::with(rules, Some(INSERT.to_vec().into()), NoSources),
        &chunks,
    );
    if obj.contains_key("encryption") {
        assert!(
            matches!(got, Err(ScanError::ForbiddenKey { .. })),
            "{got:?}"
        );
        return;
    }
    let (out, _) = got.unwrap_or_else(|e| panic!("refused a valid object: {e}"));
    let open = body.iter().position(|&b| b == b'{').unwrap_or(0);
    let next = open
        + 1
        + body[open + 1..]
            .iter()
            .position(|b| !b" \t\r\n".contains(b))
            .unwrap_or(0);
    let mut want = body[..next].to_vec();
    want.extend_from_slice(INSERT);
    if body[next] != b'}' {
        want.push(b',');
    }
    want.extend_from_slice(&body[next..]);
    assert_eq!(out, want);
    let Ok(Value::Object(parsed)) = serde_json::from_slice::<Value>(&out) else {
        panic!("output does not parse");
    };
    let mut expected: Map<String, Value> = obj;
    expected.insert(
        "encryption".into(),
        serde_json::from_slice(&INSERT[13..]).unwrap(),
    );
    assert_eq!(Value::Object(parsed), Value::Object(expected));
});
