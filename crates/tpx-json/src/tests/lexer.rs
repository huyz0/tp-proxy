//! Plan task P04.1 (spec P04.1): pass-through, structure, chunk carry.

use super::{INVALID, VALID, every_split, rules, run};
use std::sync::Arc;

use crate::{MAX_DEPTH, Rules, ScanError, Scanner};

/// P04-AC1: any valid object at any split comes out byte for byte.
#[test]
fn p04_ac1_valid_bodies_pass_through_unchanged_at_every_split() {
    for body in VALID {
        let (out, _) = every_split(body.as_bytes(), || Scanner::new(Arc::new(Rules::default())))
            .unwrap_or_else(|e| panic!("{body}: {e}"));
        assert_eq!(out, body.as_bytes());
        serde_json::from_slice::<serde_json::Value>(&out).unwrap();
    }
}

#[test]
fn deep_nesting_up_to_the_limit_is_accepted() {
    let deep = |n: usize| format!("{{\"d\":{}{}}}", "[".repeat(n), "]".repeat(n));
    let ok = deep(MAX_DEPTH);
    assert_eq!(
        run(&mut Scanner::new(rules()), &[ok.as_bytes()]).unwrap().0,
        ok.as_bytes()
    );
    let bad = deep(MAX_DEPTH + 1);
    assert!(matches!(
        run(&mut Scanner::new(rules()), &[bad.as_bytes()]),
        Err(ScanError::InvalidBody {
            reason: "nested too deeply",
            ..
        })
    ));
}

/// P04-AC7: a body that is not one well-formed object is `InvalidBody`, at
/// every split, never a panic.
#[test]
fn p04_ac7_non_objects_and_broken_structure_are_invalid_body() {
    for body in INVALID {
        let got = every_split(body, || Scanner::new(rules()));
        assert!(
            matches!(got, Err(ScanError::InvalidBody { .. })),
            "{:?}: {got:?}",
            String::from_utf8_lossy(body)
        );
    }
    let deep = format!("{{\"d\":{}", "{\"a\":".repeat(MAX_DEPTH + 1));
    assert!(matches!(
        run(&mut Scanner::new(rules()), &[deep.as_bytes()]),
        Err(ScanError::InvalidBody { .. })
    ));
}

#[test]
fn errors_name_the_offending_offset_and_stick() {
    let mut s = Scanner::new(rules());
    s.feed(b"{\"a\":1").unwrap();
    let err = s.feed(b" x").unwrap_err();
    assert_eq!(
        err,
        ScanError::InvalidBody {
            offset: 7,
            reason: "expected `,` or `}`"
        }
    );
    assert_eq!(s.feed(b"}").unwrap_err(), err);
    assert_eq!(s.finish().unwrap_err(), err);

    let mut s = Scanner::new(rules());
    let err = s.finish().unwrap_err();
    assert!(err.to_string().contains("body is empty"), "{err}");
    assert_eq!(s.finish().unwrap_err(), err);
}

#[test]
fn a_chunk_that_passes_through_is_borrowed_not_copied() {
    let mut s = Scanner::new(rules());
    for c in [&b"{\"upsert_rows\":[{\"id\":"[..], b"1,\"v\":[0.5]}]", b"}"] {
        let o = s.feed(c).unwrap();
        assert!(o.is_unchanged());
        assert_eq!(o.bytes().as_ptr(), c.as_ptr());
    }
    s.finish().unwrap();
    let mut s = Scanner::new(rules());
    assert!(s.feed(b"").unwrap().is_unchanged());
}

#[test]
fn a_long_key_is_refused_before_it_is_buffered() {
    let key = "k".repeat(crate::KEY_CAP + 1);
    let body = format!("{{\"{key}\":1}}");
    let got = every_split(body.as_bytes(), || Scanner::new(rules()));
    assert!(
        matches!(
            got,
            Err(ScanError::InvalidBody {
                reason: "top-level key is too long",
                ..
            })
        ),
        "{got:?}"
    );
    let ok = format!("{{\"{}\":1}}", "k".repeat(crate::KEY_CAP));
    assert!(run(&mut Scanner::new(rules()), &[ok.as_bytes()]).is_ok());
}
