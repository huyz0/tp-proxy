//! Bodies serde_json accepts as an object, any chunking: the scanner accepts
//! them, forwards them unchanged with no rules, inserts exactly the member
//! when asked, reports exactly the top-level keys serde_json sees (in order,
//! duplicates included), refuses a top-level `encryption`, and with the
//! write rules maps every top-level source and refuses only a source or a
//! forbidden key.

#![no_main]

use std::fmt;
use std::sync::Arc;

use libfuzzer_sys::fuzz_target;
use serde::de::{Deserializer, MapAccess, Visitor};
use serde_json::Value;
use tpx_core::{LogicalNamespaceRef, PhysicalNamespace};
use tpx_json::{KEY_CAP, NoSources, Rules, ScanError, Scanner, SourceMap};

#[path = "common.rs"]
mod common;

const INSERT: &[u8] = br#""encryption":{"mode":"customer-managed","key_name":"k"}"#;
const SOURCES: [&str; 3] = [
    "copy_from_namespace",
    "branch_from_namespace",
    "source_namespace",
];
/// The top-level keys the write rules refuse.
const FORBIDDEN: [&str; 3] = ["encryption", "dest_encryption", "source_api_key"];

/// Top-level members in body order, duplicates kept.
struct Members(Vec<(String, Value)>);

impl<'de> serde::Deserialize<'de> for Members {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = Members;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> Result<Members, A::Error> {
                let mut out = Vec::new();
                while let Some(kv) = m.next_entry::<String, Value>()? {
                    out.push(kv);
                }
                Ok(Members(out))
            }
        }
        d.deserialize_map(V)
    }
}

fn scan<M: SourceMap>(
    s: &mut Scanner<M>,
    chunks: &[&[u8]],
) -> Result<(Vec<u8>, Vec<String>), ScanError> {
    let mut out = Vec::new();
    let mut keys = Vec::new();
    for c in chunks {
        let o = s.feed(c)?;
        out.extend_from_slice(o.bytes());
        keys.extend(o.keys().map(|k| k.name.to_owned()));
    }
    s.finish()?;
    Ok((out, keys))
}

fn map(_: &str, l: LogicalNamespaceRef<'_>) -> Option<PhysicalNamespace> {
    PhysicalNamespace::parse(&format!("t_f__{}", l.as_str())).ok()
}

/// Whether `v`, a source value in the scanner's output, is mapped.
fn mapped(v: &Value) -> bool {
    let name = match v {
        Value::Null => return true,
        Value::String(s) => s,
        Value::Object(o) if !o.contains_key("source_api_key") => match o.get("source_namespace") {
            Some(Value::String(s)) => s,
            _ => return false,
        },
        _ => return false,
    };
    name.starts_with("t_f__")
}

fuzz_target!(|data: &[u8]| {
    let (chunks, body) = common::chunks(data);
    let Ok(Members(members)) = serde_json::from_slice::<Members>(body) else {
        return;
    };
    let names: Vec<String> = members.iter().map(|(k, _)| k.clone()).collect();

    // No rules: byte for byte, and the same keys in the same order. The one
    // refusal a valid object may meet is a key over the cap, which needs a
    // decoded key of at least a sixth of it (an escape is at most six bytes).
    let (out, keys) = match scan(&mut Scanner::new(Arc::new(Rules::default())), &chunks) {
        Ok(r) => r,
        Err(ScanError::InvalidBody {
            reason: "top-level key is too long",
            ..
        }) if names.iter().any(|k| k.len() > KEY_CAP / 6) => {
            return;
        }
        Err(e) => panic!("refused a valid object: {e}"),
    };
    assert_eq!(out, body);
    assert_eq!(keys, names);

    // Forbid `encryption` and insert ours: refused exactly when the client
    // sent one; otherwise the insertion is the only change.
    let rules = Arc::new(Rules::new(&["encryption"], &[]));
    let got = scan(
        &mut Scanner::with(rules, Some(INSERT.into()), NoSources),
        &chunks,
    );
    if names.iter().any(|k| k == "encryption") {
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
    let Ok(Members(parsed)) = serde_json::from_slice::<Members>(&out) else {
        panic!("output does not parse");
    };
    assert_eq!(parsed.len(), members.len() + 1);
    assert_eq!(parsed[0].0, "encryption");
    assert_eq!(&parsed[1..], &members[..]);

    // The write rules: when accepted, every top-level source is mapped and
    // every other member is untouched.
    let got = scan(
        &mut Scanner::with(Arc::new(Rules::turbopuffer_write()), None, map),
        &chunks,
    );
    let Ok((out, _)) = got else {
        assert!(
            names
                .iter()
                .any(|k| SOURCES.contains(&k.as_str()) || FORBIDDEN.contains(&k.as_str())),
            "{got:?}"
        );
        return;
    };
    let Ok(Members(parsed)) = serde_json::from_slice::<Members>(&out) else {
        panic!("rewritten output does not parse");
    };
    assert_eq!(parsed.len(), members.len());
    for ((k, v), (k0, v0)) in parsed.iter().zip(&members) {
        assert_eq!(k, k0);
        if SOURCES.contains(&k.as_str()) {
            assert!(mapped(v), "{k}: {v}");
        } else {
            assert_eq!(v, v0);
        }
    }
});
