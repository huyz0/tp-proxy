//! A scanner's buffers, kept between bodies so that a caller which scans
//! many bodies, such as one Envoy worker, allocates them once.

use std::sync::Arc;

use super::{Scanner, State};
use crate::lex::Stack;
use crate::output::KeyRecord;
use crate::rules::{Rules, SourceMap};

/// The growable buffers of one [`Scanner`], empty, with whatever capacity
/// earlier bodies left them. [`Scanner::reusing`] takes them and
/// [`Scanner::recycle`] gives them back with every byte of their capacity
/// zeroed: they may have held the inserted member, which carries the
/// tenant's key name, or a held source with the client's credential, and a
/// buffer emptied mid-body keeps those bytes past its length.
#[derive(Default)]
pub struct ScanBuffers {
    pub(super) insert: Vec<u8>,
    pub(super) key_raw: Vec<u8>,
    pub(super) key: String,
    pub(super) held: Vec<u8>,
    pub(super) out: Vec<u8>,
    pub(super) scratch: Vec<u8>,
    pub(super) names: String,
    pub(super) keys: Vec<KeyRecord>,
}

impl ScanBuffers {
    /// The bytes their capacity holds, so a caller can bound what it keeps.
    #[must_use]
    pub fn capacity_bytes(&self) -> usize {
        self.insert.capacity()
            + self.key_raw.capacity()
            + self.key.capacity()
            + self.held.capacity()
            + self.out.capacity()
            + self.scratch.capacity()
            + self.names.capacity()
            + self.keys.capacity() * size_of::<KeyRecord>()
    }
}

/// Shows the capacity only: the buffers may hold the tenant's key name.
impl std::fmt::Debug for ScanBuffers {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScanBuffers")
            .field("capacity_bytes", &self.capacity_bytes())
            .finish_non_exhaustive()
    }
}

/// Zero every byte of `v`'s capacity, not only its length, and empty it:
/// a buffer cleared and refilled shorter keeps the old bytes past its
/// length. One `memset`; `black_box` keeps it when `v` is freed next.
pub fn wipe(v: &mut Vec<u8>) {
    let cap = v.capacity();
    v.clear();
    v.resize(cap, 0);
    std::hint::black_box(v.as_slice());
    #[cfg(test)]
    WIPED.with_borrow_mut(|w| w.push((v.len(), v.iter().all(|&b| b == 0))));
    v.clear();
}

/// Zero `v` up to its length and empty it: enough for a buffer that only
/// ever grew while in use, since every byte it was given is below its
/// length. A buffer that may have been cleared and refilled shorter needs
/// [`wipe`].
pub fn wipe_grown(v: &mut Vec<u8>) {
    v.fill(0);
    std::hint::black_box(v.as_slice());
    #[cfg(test)]
    WIPED.with_borrow_mut(|w| w.push((v.len(), v.iter().all(|&b| b == 0))));
    v.clear();
}

/// [`wipe`] for a `String`'s bytes.
fn wipe_string(s: &mut String) {
    let mut v = std::mem::take(s).into_bytes();
    wipe(&mut v);
    // Empty bytes are valid UTF-8, so the capacity is kept.
    *s = String::from_utf8(v).unwrap_or_default();
}

#[cfg(test)]
thread_local! {
    /// What each [`wipe`] on this thread zeroed: the bytes it covered, and
    /// whether all of them were zero.
    static WIPED: std::cell::RefCell<Vec<(usize, bool)>> = const { std::cell::RefCell::new(Vec::new()) };
}

impl<M: SourceMap> Scanner<M> {
    /// [`Scanner::with`], in `bufs`, copying `insert` into them.
    #[must_use]
    pub fn reusing(
        rules: Arc<Rules>,
        insert: Option<&[u8]>,
        map: M,
        mut bufs: ScanBuffers,
    ) -> Self {
        bufs.insert.clear();
        bufs.insert.extend_from_slice(insert.unwrap_or_default());
        Self::from_buffers(rules, map, bufs)
    }

    pub(super) fn from_buffers(rules: Arc<Rules>, map: M, b: ScanBuffers) -> Self {
        Self {
            rules,
            insert: b.insert,
            map,
            state: State::Start,
            stack: Stack::new(),
            offset: 0,
            mark: 0,
            key_raw: b.key_raw,
            key: b.key,
            rewriting: false,
            holding: false,
            held: b.held,
            value_start: 0,
            out: b.out,
            scratch: b.scratch,
            names: b.names,
            keys: b.keys,
            failed: None,
            suspended: false,
            stop: None,
        }
    }
}

impl<M> Scanner<M> {
    /// Take the buffers back, zeroed and empty, for the next body. The
    /// scanner is left without them; it is only fit to be dropped.
    pub fn recycle(&mut self) -> ScanBuffers {
        let mut b = ScanBuffers {
            insert: std::mem::take(&mut self.insert),
            key_raw: std::mem::take(&mut self.key_raw),
            key: std::mem::take(&mut self.key),
            held: std::mem::take(&mut self.held),
            out: std::mem::take(&mut self.out),
            scratch: std::mem::take(&mut self.scratch),
            names: std::mem::take(&mut self.names),
            keys: std::mem::take(&mut self.keys),
        };
        for v in [
            &mut b.insert,
            &mut b.key_raw,
            &mut b.held,
            &mut b.out,
            &mut b.scratch,
        ] {
            wipe(v);
        }
        wipe_string(&mut b.key);
        wipe_string(&mut b.names);
        // Offsets and lengths only.
        b.keys.clear();
        b
    }
}

#[cfg(test)]
mod tests {
    use tpx_core::{LogicalNamespaceRef, PhysicalNamespace};

    use super::*;
    use crate::{NoSources, ScanError};

    const MEMBER: &[u8] = br#""encryption":{"key_name":"secret-key-name"}"#;

    fn scan(s: &mut Scanner<NoSources>) -> Vec<u8> {
        let out = s
            .feed(br#"{"upsert_rows":[{"id":1}]}"#)
            .unwrap()
            .bytes()
            .to_vec();
        s.finish().unwrap();
        out
    }

    fn acme(_: &str, l: LogicalNamespaceRef<'_>) -> Option<PhysicalNamespace> {
        PhysicalNamespace::parse(&format!("t_acme__{}", l.as_str())).ok()
    }

    /// Feed `events`, each owned or not, and collect what is forwarded.
    fn run<M: SourceMap>(s: &mut Scanner<M>, events: &[&[u8]]) -> Result<Vec<u8>, ScanError> {
        let mut out = Vec::new();
        for e in events {
            out.extend_from_slice(s.feed(e)?.bytes());
        }
        s.finish()?;
        Ok(out)
    }

    #[test]
    fn a_wipe_zeroes_the_whole_capacity_not_only_the_length() {
        let mut v = b"the tenant's key name, long".to_vec();
        v.clear();
        v.extend_from_slice(b"short");
        let cap = v.capacity();
        WIPED.with_borrow_mut(Vec::clear);
        wipe(&mut v);
        assert_eq!(WIPED.with_borrow(Clone::clone), [(cap, true)]);
        assert!(v.is_empty());
        assert_eq!(v.capacity(), cap);
    }

    #[test]
    fn a_grown_buffer_is_wiped_over_its_length() {
        let mut v = Vec::with_capacity(64);
        v.extend_from_slice(b"Bearer secret");
        WIPED.with_borrow_mut(Vec::clear);
        wipe_grown(&mut v);
        assert_eq!(WIPED.with_borrow(Clone::clone), [(13, true)]);
        assert!(v.is_empty() && v.capacity() >= 64);
    }

    #[test]
    fn a_body_whose_buffers_shrank_mid_body_is_wiped_over_their_capacity() {
        // Event 1 takes the member into `out`; event 2 rewrites a source,
        // so `out` is cleared and refilled shorter, the member past its end.
        let rules = Arc::new(Rules::turbopuffer_write());
        let mut s = Scanner::with(Arc::clone(&rules), Some(MEMBER.into()), acme);
        let got = run(
            &mut s,
            &[
                br#"{"upsert_rows":[{"id":1,"title":"a long enough first event"}],"#,
                br#""copy_from_namespace":"b"}"#,
            ],
        )
        .unwrap();
        assert!(got.windows(15).any(|w| w == b"secret-key-name"));
        let caps = [
            s.insert.capacity(),
            s.key_raw.capacity(),
            s.held.capacity(),
            s.out.capacity(),
            s.scratch.capacity(),
            s.key.capacity(),
            s.names.capacity(),
        ];
        assert!(
            s.out.len() < s.out.capacity(),
            "`out` shrank: bytes sit past its end"
        );
        WIPED.with_borrow_mut(Vec::clear);
        let b = s.recycle();
        // Each buffer was zeroed over its whole capacity, `out` included.
        let wiped = WIPED.with_borrow(Clone::clone);
        assert_eq!(wiped, caps.map(|c| (c, true)));
        assert!(b.out.is_empty() && b.out.capacity() == caps[3]);
    }

    #[test]
    fn a_reused_scanner_scans_like_a_new_one_and_keeps_its_capacity() {
        let rules = Arc::new(Rules::turbopuffer_write());
        let mut first = Scanner::with(Arc::clone(&rules), Some(MEMBER.into()), NoSources);
        let want = scan(&mut first);
        let bufs = first.recycle();
        let kept = bufs.capacity_bytes();
        assert!(kept > 0);
        let mut again = Scanner::reusing(Arc::clone(&rules), Some(MEMBER), NoSources, bufs);
        assert_eq!(scan(&mut again), want);
        let mut plain = Scanner::reusing(rules, None, NoSources, again.recycle());
        assert_eq!(scan(&mut plain), br#"{"upsert_rows":[{"id":1}]}"#);
        assert!(plain.recycle().capacity_bytes() >= kept);
    }

    #[test]
    fn buffers_from_a_failed_or_rewritten_body_scan_the_next_one_the_same() {
        let rules = Arc::new(Rules::turbopuffer_write());
        let body: [&[u8]; 2] = [br#"{"copy_from_namespace":"b","#, br#""upsert_rows":[]}"#];
        let want = run(
            &mut Scanner::with(Arc::clone(&rules), Some(MEMBER.into()), acme),
            &body,
        )
        .unwrap();
        // A body that fails half way, then one with a held rewrite.
        let mut failed = Scanner::with(Arc::clone(&rules), Some(MEMBER.into()), acme);
        assert!(run(&mut failed, &[br#"{"upsert_rows":[1"#, b"x"]).is_err());
        let mut next = Scanner::reusing(Arc::clone(&rules), Some(MEMBER), acme, failed.recycle());
        assert_eq!(run(&mut next, &body).unwrap(), want);
        let mut again = Scanner::reusing(rules, Some(MEMBER), acme, next.recycle());
        assert_eq!(run(&mut again, &body).unwrap(), want);
    }

    #[test]
    fn recycled_buffers_are_empty_and_say_nothing() {
        let rules = Arc::new(Rules::turbopuffer_write());
        let mut s = Scanner::with(rules, Some(MEMBER.into()), NoSources);
        scan(&mut s);
        let b = s.recycle();
        assert!(b.insert.is_empty() && b.out.is_empty() && b.held.is_empty());
        assert!(b.key.is_empty() && b.names.is_empty() && b.keys.is_empty());
        assert!(!format!("{b:?}").contains("key_name"));
    }
}
