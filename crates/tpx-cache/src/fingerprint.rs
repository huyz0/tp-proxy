//! Fingerprints (ADR 0005) and the `key_headers` sets the cache has seen.
//!
//! A fingerprint is a SHA-256 over the request's namespace and, for each name
//! in one `key_headers` set, that header's values. Every field is length
//! prefixed (a LEB128 varint) and an absent header is a distinct marker, so no two different
//! inputs share an encoding: `a: "bc"` and `ab: "c"` differ, and so do an
//! absent header and an empty one.
//!
//! A route tag comes first (ADR 0034). A grant is cached per route class
//! ([`RouteClass`]): a resolver that answers a read may refuse a write by
//! the same caller, so an answer for one class never serves another. A
//! refusal is remembered per route, so refusing one route does not refuse
//! its neighbours. The namespace slot follows: a namespace route hashes
//! `1, len, name`, and a route that names no namespace hashes `0`.

use sha2::{Digest, Sha256};
use tpx_core::{Fingerprint, Header, KeyHeaders, LogicalNamespaceRef, Route};

/// Read access to a request's headers, by lowercased name. The filter
/// implements it over Envoy's header map; [`Header`] slices implement it for
/// tests and for the miss path, which holds the copied headers.
pub trait HeaderSource {
    /// Call `f` with each value of `name`, in the order the request holds
    /// them. A header that is absent calls `f` zero times.
    fn each_value(&self, name: &str, f: &mut dyn FnMut(&[u8]));
}

impl HeaderSource for [Header] {
    fn each_value(&self, name: &str, f: &mut dyn FnMut(&[u8])) {
        for h in self.iter().filter(|h| &*h.name == name) {
            f(h.value.expose());
        }
    }
}

impl HeaderSource for Vec<Header> {
    fn each_value(&self, name: &str, f: &mut dyn FnMut(&[u8])) {
        self.as_slice().each_value(name, f);
    }
}

/// Version tag, so a change to the encoding can never match an old digest.
const VERSION: u8 = 2;

/// Which cached answer a route may share (ADR 0034). Within a class the
/// grant's [`tpx_core::Permissions`] decide route by route; across classes
/// the resolver is asked again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteClass {
    /// Routes that read: query, explain, schema and metadata reads, cache
    /// warming, operation polls and `List`.
    Read,
    /// Routes that change a namespace or read it as a debug tool: writes,
    /// schema updates, metadata patches, copies, deletes and recall.
    Mutate,
    /// An operator's pass-through rule (ADR 0030).
    PassThrough,
}

impl RouteClass {
    /// The class of `route`.
    #[must_use]
    pub const fn of(route: Route) -> Self {
        match route {
            Route::Query
            | Route::ExplainQuery
            | Route::GetSchema
            | Route::GetMetadata
            | Route::HintCacheWarm
            | Route::PollOperation
            | Route::List => Self::Read,
            Route::Write
            | Route::AsyncCopy
            | Route::DeleteNamespace
            | Route::UpdateSchema
            | Route::PatchMetadata
            | Route::Recall => Self::Mutate,
            Route::PassThrough => Self::PassThrough,
        }
    }

    const fn tag(self) -> u8 {
        match self {
            Self::Read => 1,
            Self::Mutate => 2,
            Self::PassThrough => 3,
        }
    }
}

/// The tag a refusal is remembered under: one per route, apart from the
/// class tags.
const fn route_tag(route: Route) -> u8 {
    // Exhaustive, so a new route cannot share another's tag.
    0x80 | match route {
        Route::Write => 0,
        Route::AsyncCopy => 1,
        Route::Query => 2,
        Route::ExplainQuery => 3,
        Route::DeleteNamespace => 4,
        Route::GetSchema => 5,
        Route::UpdateSchema => 6,
        Route::GetMetadata => 7,
        Route::PatchMetadata => 8,
        Route::HintCacheWarm => 9,
        Route::Recall => 10,
        Route::PollOperation => 11,
        Route::List => 12,
        Route::PassThrough => 13,
    }
}

/// `n` as a LEB128 varint: one byte below 128, so a typical request
/// (namespace, one key header) fits one SHA-256 block.
fn put_len(h: &mut Sha256, n: usize) {
    let mut buf = [0u8; 10];
    let mut i = 0;
    let mut n = n as u64;
    loop {
        #[allow(clippy::cast_possible_truncation)] // masked to seven bits
        let low = (n & 0x7f) as u8;
        n >>= 7;
        if n == 0 {
            buf[i] = low;
            i += 1;
            break;
        }
        buf[i] = low | 0x80;
        i += 1;
    }
    h.update(&buf[..i]);
}

fn put(h: &mut Sha256, bytes: &[u8]) {
    put_len(h, bytes.len());
    h.update(bytes);
}

/// The fingerprint of a request of route class `class` for `names`, which
/// is sorted (a [`KeyHeaders`], or the union of several).
#[must_use]
pub fn fingerprint<H: HeaderSource + ?Sized>(
    class: RouteClass,
    namespace: Option<LogicalNamespaceRef<'_>>,
    names: &[Box<str>],
    headers: &H,
) -> Fingerprint {
    digest(class.tag(), namespace, names, headers)
}

/// The fingerprint a refusal of `route` is remembered under.
#[must_use]
pub fn refusal_fingerprint<H: HeaderSource + ?Sized>(
    route: Route,
    namespace: Option<LogicalNamespaceRef<'_>>,
    names: &[Box<str>],
    headers: &H,
) -> Fingerprint {
    digest(route_tag(route), namespace, names, headers)
}

fn digest<H: HeaderSource + ?Sized>(
    tag: u8,
    namespace: Option<LogicalNamespaceRef<'_>>,
    names: &[Box<str>],
    headers: &H,
) -> Fingerprint {
    let mut h = Sha256::new();
    h.update([VERSION, tag]);
    match namespace {
        None => h.update([0]),
        Some(ns) => {
            h.update([1]);
            put(&mut h, ns.as_str().as_bytes());
        }
    }
    put_len(&mut h, names.len());
    for name in names {
        put(&mut h, name.as_bytes());
        // Each value is tagged 1; the list ends with 0. Absent is a bare 0,
        // one empty value is `1, 0, 0`.
        headers.each_value(name, &mut |v| {
            h.update([1]);
            put(&mut h, v);
        });
        h.update([0]);
    }
    Fingerprint::from_bytes(h.finalize().into())
}

/// How many distinct `key_headers` sets the cache tries per request. A
/// resolver usually answers with one; each extra set costs a digest on every
/// lookup, so the list is short and a set past it is not remembered.
pub const MAX_KEY_SETS: usize = 8;

/// The `key_headers` sets seen so far, in arrival order, and the union of
/// their names, which keys singleflight and the negative cache.
#[derive(Debug, Default, Clone)]
pub struct KeySets {
    sets: Vec<KeyHeaders>,
    union: Vec<Box<str>>,
}

/// What [`KeySets::remember`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Remembered {
    /// Known already.
    Known,
    /// Added.
    Added,
    /// [`MAX_KEY_SETS`] reached; not remembered, so not worth caching under.
    Full,
}

impl KeySets {
    /// The sets, in the order lookups try them.
    #[must_use]
    pub fn sets(&self) -> &[KeyHeaders] {
        &self.sets
    }

    /// Every name in any set, sorted and deduplicated. Empty until the first
    /// successful resolve.
    #[must_use]
    pub fn union(&self) -> &[Box<str>] {
        &self.union
    }

    /// Note a set from a resolver answer.
    pub fn remember(&mut self, set: &KeyHeaders) -> Remembered {
        if self.sets.contains(set) {
            return Remembered::Known;
        }
        if self.sets.len() >= MAX_KEY_SETS {
            return Remembered::Full;
        }
        self.sets.push(set.clone());
        self.union.extend(set.names().iter().cloned());
        self.union.sort_unstable();
        self.union.dedup();
        Remembered::Added
    }
}

#[cfg(test)]
mod tests {
    use tpx_core::SecretBytes;

    use super::*;

    const R: RouteClass = RouteClass::Read;

    fn hdr(name: &str, value: &str) -> Header {
        Header {
            name: name.into(),
            value: SecretBytes::from(value.as_bytes()),
        }
    }

    fn ns(s: &str) -> LogicalNamespaceRef<'_> {
        LogicalNamespaceRef::parse(s).unwrap()
    }

    fn keys(names: &[&str]) -> KeyHeaders {
        KeyHeaders::new(names).unwrap()
    }

    /// P06-AC3: only the named headers matter.
    #[test]
    fn p06_ac3_named_headers_change_the_fingerprint_and_others_do_not() {
        let k = keys(&["x-tenant"]);
        let a = vec![hdr("x-tenant", "acme"), hdr("x-request-id", "1")];
        let b = vec![hdr("x-tenant", "beta"), hdr("x-request-id", "1")];
        let c = vec![hdr("x-tenant", "acme"), hdr("x-request-id", "2")];
        let fa = fingerprint(R, Some(ns("orders")), k.names(), &a);
        assert_ne!(fa, fingerprint(R, Some(ns("orders")), k.names(), &b));
        assert_eq!(fa, fingerprint(R, Some(ns("orders")), k.names(), &c));
    }

    #[test]
    fn namespace_and_route_class_are_part_of_the_fingerprint() {
        let k = keys(&["x-tenant"]);
        let h = vec![hdr("x-tenant", "acme")];
        let orders = fingerprint(R, Some(ns("orders")), k.names(), &h);
        assert_ne!(orders, fingerprint(R, Some(ns("orders2")), k.names(), &h));
        assert_ne!(orders, fingerprint(R, None, k.names(), &h));
        assert_ne!(
            orders,
            fingerprint(RouteClass::Mutate, Some(ns("orders")), k.names(), &h)
        );
        let none = fingerprint(R, None, k.names(), &h);
        assert_ne!(
            none,
            fingerprint(RouteClass::PassThrough, None, k.names(), &h)
        );
    }

    #[test]
    fn every_route_has_its_own_refusal_tag_apart_from_the_classes() {
        let k = keys(&["x-tenant"]);
        let h = vec![hdr("x-tenant", "acme")];
        let mut seen: Vec<Fingerprint> = Route::ALL
            .iter()
            .map(|r| refusal_fingerprint(*r, Some(ns("orders")), k.names(), &h))
            .collect();
        for c in [R, RouteClass::Mutate, RouteClass::PassThrough] {
            seen.push(fingerprint(c, Some(ns("orders")), k.names(), &h));
        }
        for (i, a) in seen.iter().enumerate() {
            for b in &seen[i + 1..] {
                assert_ne!(a, b);
            }
        }
    }

    #[test]
    fn absent_empty_and_repeated_values_are_distinct() {
        let k = keys(&["x-a"]);
        let absent: Vec<Header> = vec![];
        let empty = vec![hdr("x-a", "")];
        let two = vec![hdr("x-a", "1"), hdr("x-a", "2")];
        let joined = vec![hdr("x-a", "12")];
        let fps = [
            fingerprint(R, None, k.names(), &absent),
            fingerprint(R, None, k.names(), &empty),
            fingerprint(R, None, k.names(), &two),
            fingerprint(R, None, k.names(), &joined),
        ];
        for (i, a) in fps.iter().enumerate() {
            for b in &fps[i + 1..] {
                assert_ne!(a, b);
            }
        }
    }

    #[test]
    fn names_and_values_cannot_slide_into_each_other() {
        let ab = keys(&["a", "b"]);
        let h1 = vec![hdr("a", "xb"), hdr("b", "")];
        let h2 = vec![hdr("a", "x"), hdr("b", "b")];
        assert_ne!(
            fingerprint(R, None, ab.names(), &h1),
            fingerprint(R, None, ab.names(), &h2)
        );
        // A different set over the same headers is a different digest.
        let h = vec![hdr("a", "1"), hdr("b", "1")];
        assert_ne!(
            fingerprint(R, None, ab.names(), &h),
            fingerprint(R, None, keys(&["a"]).names(), &h)
        );
        assert_ne!(
            fingerprint(R, None, &[], h.as_slice()),
            fingerprint(R, None, keys(&["a"]).names(), &h)
        );
    }

    #[test]
    fn lengths_are_varints_so_long_values_stay_unambiguous() {
        let mut short = Sha256::new();
        put_len(&mut short, 127);
        assert_eq!(short.finalize(), Sha256::digest([127]));
        let mut two = Sha256::new();
        put_len(&mut two, 300);
        assert_eq!(two.finalize(), Sha256::digest([0xac, 0x02]));
        let mut max = Sha256::new();
        put_len(&mut max, usize::MAX);
        let mut want = [0xff_u8; 10];
        want[9] = 0x01;
        assert_eq!(max.finalize(), Sha256::digest(want));
        let k = keys(&["x-a"]);
        let long = vec![hdr("x-a", &"a".repeat(70_000))];
        let longer = vec![hdr("x-a", &"a".repeat(70_001))];
        assert_ne!(
            fingerprint(R, None, k.names(), &long),
            fingerprint(R, None, k.names(), &longer)
        );
    }

    #[test]
    fn key_sets_are_remembered_once_bounded_and_unioned() {
        let mut s = KeySets::default();
        assert!(s.union().is_empty());
        assert_eq!(s.remember(&keys(&["x-tenant"])), Remembered::Added);
        assert_eq!(s.remember(&keys(&["x-tenant"])), Remembered::Known);
        assert_eq!(
            s.remember(&keys(&["authorization", "x-tenant"])),
            Remembered::Added
        );
        let union: Vec<&str> = s.union().iter().map(|n| &**n).collect();
        assert_eq!(union, ["authorization", "x-tenant"]);
        for i in 2..MAX_KEY_SETS {
            assert_eq!(s.remember(&keys(&[&format!("x-{i}")])), Remembered::Added);
        }
        assert_eq!(s.remember(&keys(&["x-late"])), Remembered::Full);
        assert_eq!(s.sets().len(), MAX_KEY_SETS);
        assert!(!s.union().iter().any(|n| &**n == "x-late"));
    }
}
