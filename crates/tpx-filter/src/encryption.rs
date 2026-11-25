//! The encryption serializer: the only code that knows the shape of the
//! member the proxy inserts into a write (ADR 0008).
//!
//! `"encryption":{"mode":"customer-managed","key_name":"<key>","<field>":{...}}`,
//! with the context field omitted when the context is empty. Strings are
//! escaped by `serde_json` and the context is written in key order, so one
//! grant always gives the same bytes and captures replay exactly.

use std::cell::RefCell;
use std::rc::Rc;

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

/// Members built on this thread, by what they are built from. A grant's
/// member is the same bytes on every write, so a worker builds it once and
/// reuses it while the grant's key and context stay the same. Comparing
/// the `Kms` itself, not the grant's address, keeps a reused address or a
/// rotated key from ever matching the wrong member.
struct Built {
    /// [`fingerprint`] of what it is built from, checked before the rest.
    hash: u64,
    name: &'static str,
    field: Box<str>,
    kms: Kms,
    member: Rc<[u8]>,
}

/// The member carries the tenant's key name: zero it when it goes.
impl Drop for Built {
    fn drop(&mut self) {
        if let Some(m) = Rc::get_mut(&mut self.member) {
            m.fill(0);
            std::hint::black_box(&*m);
        }
    }
}

/// Members kept per thread; past this the oldest goes, so a worker that
/// writes for more CMEK tenants than this in rotation builds each time,
/// as before the memo.
const BUILT_KEPT: usize = 64;

/// A member larger than this, from a very large context, is built for each
/// write and not kept, so the memo holds at most about 512 KiB.
const BUILT_MAX_BYTES: usize = 4 << 10;

thread_local! {
    static BUILT: RefCell<(Vec<Built>, usize)> = const { RefCell::new((Vec::new(), 0)) };
}

/// A cheap prefilter over what a member is built from: the lengths, and
/// the last eight bytes of the key name, where key ids differ. A match is
/// then checked in full, so a collision costs only that check.
fn fingerprint(name: &str, kms: &Kms, context_field: &str) -> u64 {
    let key = kms.key_name().as_bytes();
    let mut tail = [0_u8; 8];
    let n = key.len().min(8);
    tail[..n].copy_from_slice(&key[key.len() - n..]);
    let lens = (key.len() as u64) << 48
        ^ (kms.encryption_context().len() as u64) << 40
        ^ (context_field.len() as u64) << 32
        ^ name.len() as u64;
    u64::from_le_bytes(tail) ^ lens.rotate_left(17)
}

/// Call `f` with [`member_named`]'s bytes, built once per worker for each
/// `name`, `kms` and `context_field`. No lock and no atomic: the list is the
/// thread's own, and its `Rc` counts are plain integers.
pub(crate) fn with_member<T>(
    name: &'static str,
    kms: &Kms,
    context_field: &str,
    f: impl FnOnce(&[u8]) -> T,
) -> T {
    let hash = fingerprint(name, kms, context_field);
    let kept = BUILT
        .try_with(|b| {
            let mut b = b.try_borrow_mut().ok()?;
            let (list, next) = &mut *b;
            if let Some(e) = list.iter().find(|e| {
                e.hash == hash && e.name == name && *e.field == *context_field && e.kms == *kms
            }) {
                return Some(Rc::clone(&e.member));
            }
            let member = member_named(name, kms, context_field);
            if member.len() > BUILT_MAX_BYTES {
                return None;
            }
            let e = Built {
                hash,
                name,
                field: context_field.into(),
                kms: kms.clone(),
                member: member.into(),
            };
            let member = Rc::clone(&e.member);
            if list.len() < BUILT_KEPT {
                list.push(e);
            } else if let Some(slot) = list.get_mut(*next % BUILT_KEPT) {
                *slot = e;
                *next = (*next + 1) % BUILT_KEPT;
            }
            Some(member)
        })
        .ok()
        .flatten();
    match kept {
        Some(m) => f(&m),
        // The thread is ending, the list is in use, or the member is too
        // large to keep: build it here.
        None => f(&member_named(name, kms, context_field)),
    }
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

    fn kept() -> usize {
        BUILT.with_borrow(|(list, _)| list.len())
    }

    #[test]
    fn a_kept_member_is_the_built_bytes_and_a_changed_key_never_matches() {
        let k = kms("arn:aws:kms:k1", &[("tenant", "acme")]);
        let built = member_named(WRITE_MEMBER, &k, "encryption_context");
        let first = with_member(WRITE_MEMBER, &k, "encryption_context", <[u8]>::to_vec);
        assert_eq!(first, &built[..]);
        let n = kept();
        let again = with_member(WRITE_MEMBER, &k, "encryption_context", <[u8]>::to_vec);
        assert_eq!((again, kept()), (first.clone(), n), "built once");
        // The same key with another context, field or member name, and a
        // rotated key, each get their own bytes.
        for (name, k2, field) in [
            (
                WRITE_MEMBER,
                kms("arn:aws:kms:k1", &[("tenant", "other")]),
                "encryption_context",
            ),
            (
                WRITE_MEMBER,
                kms("arn:aws:kms:k1", &[("tenant", "acme")]),
                "ctx",
            ),
            (
                ASYNC_COPY_MEMBER,
                kms("arn:aws:kms:k1", &[("tenant", "acme")]),
                "encryption_context",
            ),
            (
                WRITE_MEMBER,
                kms("arn:aws:kms:k2", &[("tenant", "acme")]),
                "encryption_context",
            ),
        ] {
            let got = with_member(name, &k2, field, <[u8]>::to_vec);
            assert_eq!(got, &member_named(name, &k2, field)[..]);
            assert_ne!(got, first);
        }
    }

    #[test]
    fn the_kept_members_are_bounded() {
        for i in 0..BUILT_KEPT * 2 {
            let k = kms(&format!("key-{i}"), &[]);
            let got = with_member(WRITE_MEMBER, &k, "c", <[u8]>::to_vec);
            assert_eq!(got, &member_named(WRITE_MEMBER, &k, "c")[..]);
            assert!(kept() <= BUILT_KEPT);
        }
        assert_eq!(kept(), BUILT_KEPT);
    }

    #[test]
    fn a_member_too_large_to_keep_is_built_and_not_kept() {
        let big = "v".repeat(BUILT_MAX_BYTES);
        let k = kms("k-big", &[("ctx", &big)]);
        let n = kept();
        let got = with_member(WRITE_MEMBER, &k, "c", <[u8]>::to_vec);
        assert_eq!(got, &member_named(WRITE_MEMBER, &k, "c")[..]);
        assert_eq!(kept(), n);
    }

    #[test]
    fn a_member_asked_for_while_the_list_is_in_use_is_built_anyway() {
        let k = kms("k", &[]);
        let got = BUILT.with_borrow_mut(|_| with_member(WRITE_MEMBER, &k, "c", <[u8]>::to_vec));
        assert_eq!(got, &member_named(WRITE_MEMBER, &k, "c")[..]);
    }

    #[test]
    fn an_async_copy_names_the_member_dest_encryption() {
        assert_eq!(
            text(&member_named(ASYNC_COPY_MEMBER, &kms("k", &[]), "c")),
            r#""dest_encryption":{"mode":"customer-managed","key_name":"k"}"#
        );
    }
}
