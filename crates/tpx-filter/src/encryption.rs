//! The encryption serializer: the only code that knows the shape of the
//! member the proxy inserts into a write (ADR 0008).
//!
//! `"encryption":{"mode":"customer-managed","key_name":"<key>","<field>":{...}}`,
//! with the context field omitted when the context is empty. Strings are
//! escaped by `serde_json` and the context is written in key order, so one
//! grant always gives the same bytes and captures replay exactly.

use tpx_core::Kms;

/// The member to insert into a write body for `kms`, without a trailing
/// comma (the scanner adds it). `context_field` names the context; the
/// config has already checked it ([`crate::FilterConfig::parse`]).
///
/// The bytes carry the tenant's key name: never log them.
#[must_use]
pub fn member(kms: &Kms, context_field: &str) -> Box<[u8]> {
    member_named(WRITE_MEMBER, kms, context_field)
}

/// The member's name in a write body.
pub const WRITE_MEMBER: &str = "encryption";
/// The member's name in an async copy body (`CopyFromNamespaceRequest`).
pub const ASYNC_COPY_MEMBER: &str = "dest_encryption";

/// [`member`] under another name: `dest_encryption` for an async copy.
#[must_use]
pub fn member_named(name: &str, kms: &Kms, context_field: &str) -> Box<[u8]> {
    let context = kms.encryption_context();
    let mut out = Vec::with_capacity(
        64 + name.len()
            + kms.key_name().len()
            + context_field.len()
            + context
                .iter()
                .map(|(k, v)| k.len() + v.len() + 6)
                .sum::<usize>(),
    );
    string(&mut out, name);
    out.extend_from_slice(br#":{"mode":"customer-managed","key_name":"#);
    string(&mut out, kms.key_name());
    if !context.is_empty() {
        out.push(b',');
        string(&mut out, context_field);
        out.extend_from_slice(b":{");
        for (i, (k, v)) in context.iter().enumerate() {
            if i > 0 {
                out.push(b',');
            }
            string(&mut out, k);
            out.push(b':');
            string(&mut out, v);
        }
        out.push(b'}');
    }
    out.push(b'}');
    out.into_boxed_slice()
}

fn string(out: &mut Vec<u8>, s: &str) {
    // Serializing a `str` into a `Vec` cannot fail.
    let _ = serde_json::to_writer(&mut *out, s);
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::{Value, json};
    use tpx_core::KmsProvider;

    use super::*;

    fn kms(key: &str, ctx: &[(&str, &str)]) -> Kms {
        let ctx = ctx
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect::<BTreeMap<_, _>>();
        Kms::new(KmsProvider::Aws, key.to_owned(), ctx).unwrap()
    }

    fn text(m: &[u8]) -> &str {
        std::str::from_utf8(m).unwrap()
    }

    #[test]
    fn key_and_context_are_written_byte_exact_in_key_order() {
        let m = member(
            &kms("arn:aws:kms:k1", &[("tenant", "acme"), ("app", "orders")]),
            "encryption_context",
        );
        assert_eq!(
            text(&m),
            r#""encryption":{"mode":"customer-managed","key_name":"arn:aws:kms:k1","encryption_context":{"app":"orders","tenant":"acme"}}"#
        );
    }

    #[test]
    fn an_empty_context_omits_the_field_and_the_field_name_follows_config() {
        let k = kms("projects/p/keys/k", &[]);
        assert_eq!(
            text(&member(&k, "encryption_context")),
            r#""encryption":{"mode":"customer-managed","key_name":"projects/p/keys/k"}"#
        );
        let with = kms("k", &[("a", "b")]);
        assert_eq!(
            text(&member(&with, "context")),
            r#""encryption":{"mode":"customer-managed","key_name":"k","context":{"a":"b"}}"#
        );
    }

    #[test]
    fn strings_are_escaped_so_the_member_is_always_valid_json() {
        let k = kms("k\"}\n,\"x\":1", &[("q\"", "\\\u{1}é")]);
        let m = member(&k, "ctx");
        let doc: Value = serde_json::from_slice(&[b"{", &m[..], b"}"].concat()).unwrap();
        assert_eq!(
            doc,
            json!({"encryption": {"mode": "customer-managed", "key_name": "k\"}\n,\"x\":1",
                   "ctx": {"q\"": "\\\u{1}é"}}})
        );
        assert_eq!(member(&k, "ctx"), m, "deterministic");
    }

    #[test]
    fn an_async_copy_names_the_member_dest_encryption() {
        assert_eq!(
            text(&member_named(ASYNC_COPY_MEMBER, &kms("k", &[]), "c")),
            r#""dest_encryption":{"mode":"customer-managed","key_name":"k"}"#
        );
    }
}
