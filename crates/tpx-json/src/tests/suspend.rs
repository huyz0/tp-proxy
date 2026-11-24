//! P08.3: a source the map cannot answer yet suspends the scan, which
//! resumes where it stopped once the answer is ready.

use tpx_core::{LogicalNamespaceRef, PhysicalNamespace};

use super::{rules, splits};
use crate::{ScanError, Scanner, SourceMap};

/// Waits on every source until `ready` is set, which answers one question:
/// a mapping under `t_acme__`, or a refusal for `other`. Counts questions.
#[derive(Default)]
struct Later {
    ready: bool,
    waiting: bool,
    asked: usize,
}

impl SourceMap for Later {
    fn physical(&mut self, _: &str, l: LogicalNamespaceRef<'_>) -> Option<PhysicalNamespace> {
        self.asked += 1;
        self.waiting = !std::mem::take(&mut self.ready);
        if self.waiting || l.as_str() == "other" {
            return None;
        }
        PhysicalNamespace::parse(&format!("t_acme__{}", l.as_str())).ok()
    }

    fn pending(&self) -> bool {
        self.waiting
    }
}

/// Feed `chunks`, answering each suspension and feeding the rest of the
/// chunk again, as the filter does. Returns the output and how often the
/// scan suspended.
fn run(chunks: &[&[u8]]) -> Result<(String, usize), ScanError> {
    let mut s = Scanner::with(rules(), None, Later::default());
    let mut out = Vec::new();
    let mut suspensions = 0;
    for c in chunks {
        let mut rest: &[u8] = c;
        loop {
            let o = s.feed(rest)?;
            out.extend_from_slice(o.bytes());
            let Some(n) = o.suspended() else { break };
            suspensions += 1;
            rest = &rest[n..];
            assert!(s.is_suspended());
            s.source_map_mut().ready = true;
        }
    }
    if s.is_suspended() {
        s.source_map_mut().ready = true;
        out.extend_from_slice(s.feed(b"")?.bytes());
    }
    s.finish()?;
    Ok((String::from_utf8(out).unwrap(), suspensions))
}

#[test]
fn a_pending_source_suspends_and_resumes_at_every_split() {
    let body = br#"{"upsert_rows":[{"id":1}],"copy_from_namespace":{"source_namespace":"a","source_api_key":"k"},"branch_from_namespace":"b","x":1}"#;
    let want = r#"{"upsert_rows":[{"id":1}],"copy_from_namespace":{"source_namespace":"t_acme__a"},"branch_from_namespace":"t_acme__b","x":1}"#;
    for chunks in splits(body) {
        let (out, suspensions) = run(&chunks).unwrap();
        assert_eq!(
            out,
            want,
            "{:?}",
            chunks.iter().map(|c| c.len()).collect::<Vec<_>>()
        );
        assert_eq!(
            suspensions,
            2,
            "one per source: {:?}",
            chunks.iter().map(|c| c.len()).collect::<Vec<_>>()
        );
    }
}

#[test]
fn the_suspension_point_is_the_end_of_the_held_value() {
    let body = br#"{"copy_from_namespace":"a" , "x":1}"#;
    let mut s = Scanner::with(rules(), None, Later::default());
    let o = s.feed(body).unwrap();
    assert_eq!(o.bytes(), br#"{"copy_from_namespace":"#);
    assert_eq!(o.suspended(), Some(26), "just after the closing quote");
    assert!(!o.is_unchanged());
    // Still waiting: the scan suspends again without consuming anything.
    let o = s.feed(&body[26..]).unwrap();
    assert_eq!((o.bytes(), o.suspended()), (&b""[..], Some(0)));
    assert_eq!(s.source_map_mut().asked, 2);
    s.source_map_mut().ready = true;
    let o = s.feed(&body[26..]).unwrap();
    assert_eq!(o.bytes(), br#""t_acme__a" , "x":1}"#);
    assert_eq!(o.suspended(), None);
    assert!(!s.is_suspended());
    s.finish().unwrap();
}

#[test]
fn a_refusal_after_the_wait_and_an_unresolved_end_are_errors() {
    let refused = ScanError::SourceNotPermitted {
        key: "copy_from_namespace".into(),
    };
    let mut s = Scanner::with(rules(), None, Later::default());
    let body = br#"{"copy_from_namespace":"other"}"#;
    assert_eq!(s.feed(body).unwrap().suspended(), Some(30));
    s.source_map_mut().ready = true;
    assert_eq!(s.feed(&body[30..]).unwrap_err(), refused);
    assert_eq!(s.finish().unwrap_err(), refused, "errors stick");

    let mut s = Scanner::with(rules(), None, Later::default());
    assert!(
        s.feed(br#"{"copy_from_namespace":"a"}"#)
            .unwrap()
            .suspended()
            .is_some()
    );
    assert!(matches!(
        s.finish(),
        Err(ScanError::InvalidBody {
            reason: "body ended with a source unresolved",
            ..
        })
    ));
}

#[test]
fn a_map_that_never_waits_refuses_as_before() {
    let mut s = Scanner::with(rules(), None, |_: &str, _: LogicalNamespaceRef<'_>| None);
    assert!(matches!(
        s.feed(br#"{"copy_from_namespace":"a"}"#),
        Err(ScanError::SourceNotPermitted { .. })
    ));
    assert!(format!("{s:?}").contains("suspended: false"));
}
