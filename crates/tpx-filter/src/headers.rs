//! Request headers, read once per request into one compact buffer.
//!
//! Envoy's header views are only valid inside one callback, and the
//! decision needs them across the pause of a cache miss. So the glue copies
//! the map once, into one byte buffer and one span table, and every phase
//! reads that copy. Both buffers come from a per-worker free list and go
//! back to it when the request ends, so a warm worker allocates none.

use std::cell::RefCell;
use std::fmt;

use tpx_cache::HeaderSource;
use tpx_core::{Header, SecretBytes};

use crate::pool::Pool;

#[derive(Debug, Clone, Copy)]
pub(crate) struct Span {
    name: (u32, u32),
    value: (u32, u32),
}

/// Every request header, in Envoy's order, names lowercased.
///
/// `Debug` prints the names only: values include credentials.
#[derive(Default)]
pub struct RequestHeaders {
    bytes: Vec<u8>,
    spans: Vec<Span>,
}

thread_local! {
    static FREE_BYTES: RefCell<Vec<Vec<u8>>> = const { RefCell::new(Vec::new()) };
    static FREE_SPANS: RefCell<Vec<Vec<Span>>> = const { RefCell::new(Vec::new()) };
}
/// The buffers of dropped copies, reused by the next request on the same
/// worker (see [`crate::pool`]).
static BYTES: Pool<u8> = Pool::new(&FREE_BYTES);
static SPANS: Pool<Span> = Pool::new(&FREE_SPANS);

impl Drop for RequestHeaders {
    fn drop(&mut self) {
        scrub(&mut self.bytes);
        BYTES.give(std::mem::take(&mut self.bytes));
        SPANS.give(std::mem::take(&mut self.spans));
    }
}

/// The copy holds the client's credential: zero it before the buffer is
/// reused or freed, so neither the next request on this worker nor the
/// allocator sees it. A copy only appends, so every byte it wrote is below
/// `len`; `black_box` keeps the writes when the buffer is freed next. One
/// `memset`, where `zeroize`'s byte-at-a-time volatile writes cost about
/// 250 instructions a hit.
fn scrub(bytes: &mut Vec<u8>) {
    bytes.fill(0);
    std::hint::black_box(bytes.as_slice());
    bytes.clear();
    #[cfg(test)]
    SCRUBBED.with(|n| n.set(n.get() + 1));
}

#[cfg(test)]
thread_local! {
    /// How many header copies this thread has wiped, so a test sees the
    /// wipe run on drop.
    static SCRUBBED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Clone for RequestHeaders {
    /// A copy in buffers from the same free lists.
    fn clone(&self) -> Self {
        let mut c = Self::with_capacity(self.spans.len(), self.bytes.len());
        c.bytes.extend_from_slice(&self.bytes);
        c.spans.extend_from_slice(&self.spans);
        c
    }
}

impl RequestHeaders {
    /// Empty, with room for `headers` headers totalling `bytes` bytes.
    #[must_use]
    pub fn with_capacity(headers: usize, bytes: usize) -> Self {
        Self {
            bytes: BYTES.take(bytes),
            spans: SPANS.take(headers),
        }
    }

    /// Copy `pairs` in, in order. Names are lowercased.
    pub fn from_pairs<'a, I>(pairs: I) -> Self
    where
        I: IntoIterator<Item = (&'a [u8], &'a [u8])>,
        I::IntoIter: Clone,
    {
        let pairs = pairs.into_iter();
        let (count, bytes) = pairs
            .clone()
            .fold((0, 0), |(c, b), (n, v)| (c + 1, b + n.len() + v.len()));
        let mut h = Self::with_capacity(count, bytes);
        for (n, v) in pairs {
            h.push(n, v);
        }
        h
    }

    /// Append one header. A header past 4 GiB of total size is dropped,
    /// which Envoy's own limits (60 KiB by default) never reach.
    pub fn push(&mut self, name: &[u8], value: &[u8]) {
        let Some(name_at) = u32::try_from(self.bytes.len()).ok() else {
            return;
        };
        let (Ok(name_len), Ok(value_len)) = (u32::try_from(name.len()), u32::try_from(value.len()))
        else {
            return;
        };
        let Some(value_at) = name_at.checked_add(name_len) else {
            return;
        };
        if value_at.checked_add(value_len).is_none() {
            return;
        }
        self.bytes.extend(name.iter().map(u8::to_ascii_lowercase));
        self.bytes.extend_from_slice(value);
        self.spans.push(Span {
            name: (name_at, name_len),
            value: (value_at, value_len),
        });
    }

    fn slice(&self, (at, len): (u32, u32)) -> &[u8] {
        let (at, len) = (at as usize, len as usize);
        self.bytes.get(at..at + len).unwrap_or_default()
    }

    /// Every header as `(name, value)`, in order.
    pub fn iter(&self) -> impl Iterator<Item = (&[u8], &[u8])> + '_ {
        self.spans
            .iter()
            .map(|s| (self.slice(s.name), self.slice(s.value)))
    }

    /// The first value of `name` (lowercase).
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&[u8]> {
        self.iter()
            .find(|(n, _)| *n == name.as_bytes())
            .map(|(_, v)| v)
    }

    /// The first value of `name` if it is UTF-8.
    #[must_use]
    pub fn get_str(&self, name: &str) -> Option<&str> {
        self.get(name).and_then(|v| std::str::from_utf8(v).ok())
    }

    /// How many headers.
    #[must_use]
    pub fn len(&self) -> usize {
        self.spans.len()
    }

    /// No headers.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.spans.is_empty()
    }

    /// The headers as the resolver receives them. Only a miss builds this;
    /// names that are not UTF-8 cannot be sent and are skipped.
    #[must_use]
    pub fn to_resolve_headers(&self) -> Vec<Header> {
        self.iter()
            .filter_map(|(n, v)| {
                Some(Header {
                    name: std::str::from_utf8(n).ok()?.into(),
                    value: SecretBytes::new(v.to_vec()),
                })
            })
            .collect()
    }
}

impl HeaderSource for RequestHeaders {
    fn each_value(&self, name: &str, f: &mut dyn FnMut(&[u8])) {
        for (n, v) in self.iter() {
            if n == name.as_bytes() {
                f(v);
            }
        }
    }
}

impl fmt::Debug for RequestHeaders {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list()
            .entries(self.iter().map(|(n, _)| String::from_utf8_lossy(n)))
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dropped_copy_is_wiped_and_its_buffer_reused_empty() {
        let h = RequestHeaders::from_pairs([(&b"authorization"[..], &b"Bearer secret"[..])]);
        let held = h.bytes.as_ptr();
        let before = SCRUBBED.with(std::cell::Cell::get);
        drop(h);
        assert_eq!(SCRUBBED.with(std::cell::Cell::get), before + 1);
        let next = BYTES.take(1);
        assert_eq!(next.as_ptr(), held, "the wiped buffer is the one reused");
        assert!(next.is_empty());
    }

    #[test]
    fn scrubbing_empties_the_buffer() {
        let mut v = b"Bearer secret".to_vec();
        scrub(&mut v);
        assert!(v.is_empty());
    }

    #[test]
    fn a_clone_reads_the_same_and_is_wiped_too() {
        let h = sample();
        let c = h.clone();
        assert!(h.iter().eq(c.iter()));
        assert!(h.iter().next().is_some());
        let before = SCRUBBED.with(std::cell::Cell::get);
        drop((h, c));
        assert_eq!(SCRUBBED.with(std::cell::Cell::get), before + 2);
    }

    fn holds(v: &SecretBytes, want: &[u8]) -> bool {
        v.expose() == want
    }

    fn sample() -> RequestHeaders {
        RequestHeaders::from_pairs([
            (&b":method"[..], &b"POST"[..]),
            (b"X-Tenant", b"acme"),
            (b"x-multi", b"a"),
            (b"x-multi", b"b"),
        ])
    }

    #[test]
    fn reads_first_values_and_lowercases_names() {
        let h = sample();
        assert_eq!(h.len(), 4);
        assert!(!h.is_empty());
        assert_eq!(h.get("x-tenant"), Some(&b"acme"[..]));
        assert_eq!(h.get_str(":method"), Some("POST"));
        assert_eq!(h.get("x-multi"), Some(&b"a"[..]));
        assert_eq!(h.get("absent"), None);
    }

    #[test]
    fn a_non_utf8_value_has_no_str() {
        let h = RequestHeaders::from_pairs([(&b"x"[..], &[0xff_u8][..])]);
        assert_eq!(h.get_str("x"), None);
        assert_eq!(h.get("x"), Some(&[0xff_u8][..]));
    }

    #[test]
    fn every_value_of_a_name_in_order() {
        let h = sample();
        let mut seen = Vec::new();
        h.each_value("x-multi", &mut |v| seen.push(v.to_vec()));
        assert_eq!(seen, [b"a".to_vec(), b"b".to_vec()]);
    }

    #[test]
    fn resolve_headers_keep_every_header_and_skip_bad_names() {
        let mut h = sample();
        h.push(&[0xff], b"v");
        let r = h.to_resolve_headers();
        let names: Vec<_> = r.iter().map(|h| &*h.name).collect();
        assert_eq!(names, [":method", "x-tenant", "x-multi", "x-multi"]);
        assert!(holds(&r[1].value, b"acme"));
    }

    #[test]
    fn debug_shows_names_not_values() {
        let d = format!("{:?}", sample());
        assert!(d.contains("x-tenant"), "{d}");
        assert!(!d.contains("acme"), "{d}");
    }

    #[test]
    fn empty_by_default() {
        let h = RequestHeaders::default();
        assert!(h.is_empty());
        assert_eq!(h.iter().count(), 0);
    }
}
