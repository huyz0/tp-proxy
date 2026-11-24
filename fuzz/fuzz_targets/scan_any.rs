//! Any bytes, any chunking, every rule: the scanner never panics, and once it
//! fails it keeps failing with the same error.

#![no_main]

use std::sync::Arc;

use libfuzzer_sys::fuzz_target;
use tpx_core::{LogicalNamespaceRef, PhysicalNamespace};
use tpx_json::{Rules, Scanner};

#[path = "common.rs"]
mod common;

fn map(_: &str, l: LogicalNamespaceRef<'_>) -> Option<PhysicalNamespace> {
    if l.as_str().starts_with('x') {
        return None;
    }
    PhysicalNamespace::parse(&format!("t_f__{}", l.as_str())).ok()
}

fuzz_target!(|data: &[u8]| {
    let (chunks, _) = common::chunks(data);
    let insert = data.first().is_some_and(|b| b & 0x10 != 0);
    let mut s = Scanner::with(
        Arc::new(Rules::turbopuffer_write()),
        insert.then(|| {
            br#""encryption":{"mode":"customer-managed","key_name":"k"}"#
                .to_vec()
                .into()
        }),
        map,
    );
    let mut failed = None;
    for c in &chunks {
        match s.feed(c) {
            Ok(o) => {
                assert!(failed.is_none(), "fed bytes after an error");
                let _ = o.keys().count();
            }
            Err(e) => {
                if let Some(f) = &failed {
                    assert_eq!(f, &e, "errors stick");
                }
                failed = Some(e);
            }
        }
    }
    let end = s.finish();
    if let Some(f) = failed {
        assert_eq!(end, Err(f));
    }
});
