//! Rewriting a copy or branch source: the one place the scanner parses a
//! value. The value is small and already held whole, so it is parsed strictly
//! with `serde_json` and serialized again.

use std::collections::BTreeMap;

use serde_json::value::RawValue;
use tpx_core::LogicalNamespaceRef;

use crate::ScanError;
use crate::rules::SourceMap;

/// The member of a source object that names the namespace.
const SOURCE_NAMESPACE: &str = "source_namespace";
/// The member of a source object that carries another account's key. The
/// proxy supplies the credential, so this never reaches upstream.
const SOURCE_API_KEY: &str = "source_api_key";

/// Write into `out` the rewritten form of `raw`, the value of top-level key
/// `key` that begins at body offset `at`.
///
/// A string is a source namespace and becomes the mapped one. An object has
/// its `source_namespace` mapped, its `source_api_key` dropped, and any other
/// member kept as sent. `null` names no source and passes through.
pub(crate) fn rewrite<M: SourceMap>(
    key: &str,
    raw: &[u8],
    at: u64,
    map: &mut M,
    out: &mut Vec<u8>,
) -> Result<(), ScanError> {
    let invalid = |reason| ScanError::InvalidBody { offset: at, reason };
    out.clear();
    match raw.first() {
        Some(b'"') => {
            let name: String =
                serde_json::from_slice(raw).map_err(|_| invalid("malformed source namespace"))?;
            push_string(out, &physical(key, &name, map)?);
        }
        Some(b'{') => {
            let members: BTreeMap<String, &RawValue> =
                serde_json::from_slice(raw).map_err(|_| invalid("malformed source object"))?;
            let name: String = members
                .get(SOURCE_NAMESPACE)
                .and_then(|v| serde_json::from_str(v.get()).ok())
                .ok_or_else(|| invalid("source object has no string `source_namespace`"))?;
            out.push(b'{');
            push_string(out, SOURCE_NAMESPACE);
            out.push(b':');
            push_string(out, &physical(key, &name, map)?);
            for (k, v) in &members {
                if k != SOURCE_NAMESPACE && k != SOURCE_API_KEY {
                    out.push(b',');
                    push_string(out, k);
                    out.push(b':');
                    out.extend_from_slice(v.get().as_bytes());
                }
            }
            out.push(b'}');
        }
        Some(b'n') if raw == b"null" => out.extend_from_slice(raw),
        _ => return Err(invalid("source must be a string or an object")),
    }
    Ok(())
}

fn physical<M: SourceMap>(key: &str, name: &str, map: &mut M) -> Result<String, ScanError> {
    let refused = || ScanError::SourceNotPermitted { key: key.into() };
    let logical = LogicalNamespaceRef::parse(name).map_err(|_| refused())?;
    let physical = map.physical(key, logical).ok_or_else(refused)?;
    Ok(physical.as_str().to_owned())
}

fn push_string(out: &mut Vec<u8>, s: &str) {
    // Serializing a `str` into a `Vec` cannot fail.
    let _ = serde_json::to_writer(&mut *out, s);
}

#[cfg(test)]
mod tests {
    use tpx_core::PhysicalNamespace;

    use super::*;

    fn acme(_: &str, l: LogicalNamespaceRef<'_>) -> Option<PhysicalNamespace> {
        (l.as_str() != "other")
            .then(|| PhysicalNamespace::parse(&format!("t_acme__{}", l.as_str())).ok())
            .flatten()
    }

    fn run(raw: &str) -> Result<String, ScanError> {
        let mut out = Vec::new();
        rewrite(
            "copy_from_namespace",
            raw.as_bytes(),
            7,
            &mut acme,
            &mut out,
        )?;
        Ok(String::from_utf8(out).unwrap())
    }

    #[test]
    fn strings_and_objects_are_mapped() {
        assert_eq!(run(r#""a""#).unwrap(), r#""t_acme__a""#);
        assert_eq!(
            run(r#"{"source_region":"aws-us-east-1","source_api_key":"k","source_namespace":"a"}"#)
                .unwrap(),
            r#"{"source_namespace":"t_acme__a","source_region":"aws-us-east-1"}"#
        );
        assert_eq!(
            run(r#"{"source_namespace":"a","source_api_key":"k","n":1.000000000000000000001}"#)
                .unwrap(),
            r#"{"source_namespace":"t_acme__a","n":1.000000000000000000001}"#
        );
        assert_eq!(run("null").unwrap(), "null");
    }

    #[test]
    fn refused_and_malformed_sources_are_errors() {
        let refused = ScanError::SourceNotPermitted {
            key: "copy_from_namespace".into(),
        };
        assert_eq!(run(r#""other""#), Err(refused.clone()));
        assert_eq!(run(r#""a/b""#), Err(refused.clone()));
        assert_eq!(run(r#"{"source_namespace":"..","x":1}"#), Err(refused));
        for bad in [
            r#""a"#,
            r#"{"source_namespace":1}"#,
            r#"{"source_api_key":"k"}"#,
            r#"{"source_namespace":"a",}"#,
            "[1]",
            "7",
            "nul",
        ] {
            assert!(
                matches!(run(bad), Err(ScanError::InvalidBody { offset: 7, .. })),
                "{bad}"
            );
        }
    }
}
