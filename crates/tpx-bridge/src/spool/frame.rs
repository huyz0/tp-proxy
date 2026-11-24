//! One spooled entry on disk: `[len: u32 LE][crc32: u32 LE][payload]`, the
//! payload being the topic, key, headers and value of a capture record.
//! The checksum finds a torn write at the tail after a crash.

use tpx_core::capture::{CaptureRecord, Topic};

/// A record and where it goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The topic.
    pub topic: Topic,
    /// The record.
    pub record: CaptureRecord,
}

/// Bytes before a frame's payload.
pub(super) const HEADER: usize = 8;

fn put(out: &mut Vec<u8>, bytes: &[u8]) {
    // A record's parts are bounded by the bridge's body cap, far under 4 GiB.
    out.extend_from_slice(&u32::try_from(bytes.len()).unwrap_or(u32::MAX).to_le_bytes());
    out.extend_from_slice(bytes);
}

/// The whole frame for `e`.
pub(super) fn encode(e: &Entry) -> Vec<u8> {
    let mut p = Vec::with_capacity(e.record.value.len() + 512);
    p.push(match e.topic {
        Topic::Mutations => 0,
        Topic::DeadLetter => 1,
    });
    put(&mut p, e.record.key().as_bytes());
    let headers = e.record.headers();
    put(
        &mut p,
        &u32::try_from(headers.len()).unwrap_or(0).to_le_bytes(),
    );
    for (k, v) in &headers {
        put(&mut p, k.as_bytes());
        put(&mut p, v.as_bytes());
    }
    put(&mut p, &e.record.value);
    let mut f = Vec::with_capacity(HEADER + p.len());
    f.extend_from_slice(&u32::try_from(p.len()).unwrap_or(u32::MAX).to_le_bytes());
    f.extend_from_slice(&crc32fast::hash(&p).to_le_bytes());
    f.extend_from_slice(&p);
    f
}

/// What [`decode`] found at the start of a buffer.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Read {
    /// A whole, valid frame of this many bytes.
    Frame(Box<Entry>, usize),
    /// The buffer ends inside a frame.
    Short,
    /// The checksum or the payload is wrong.
    Corrupt,
}

struct Cursor<'a>(&'a [u8]);

impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.0.len() < n {
            return None;
        }
        let (a, b) = self.0.split_at(n);
        self.0 = b;
        Some(a)
    }

    fn u32(&mut self) -> Option<usize> {
        let b: [u8; 4] = self.take(4)?.try_into().ok()?;
        usize::try_from(u32::from_le_bytes(b)).ok()
    }

    fn part(&mut self) -> Option<&'a [u8]> {
        let n = self.u32()?;
        self.take(n)
    }
}

fn payload(p: &[u8]) -> Option<Entry> {
    let mut c = Cursor(p);
    let topic = match c.take(1)? {
        [0] => Topic::Mutations,
        [1] => Topic::DeadLetter,
        _ => return None,
    };
    let key = c.part()?;
    let n = Cursor(c.part()?).u32()?;
    let mut headers = Vec::with_capacity(n.min(64));
    for _ in 0..n {
        let k = std::str::from_utf8(c.part()?).ok()?;
        headers.push((k, c.part()?));
    }
    let value = c.part()?.to_vec();
    if !c.0.is_empty() {
        return None;
    }
    let record = CaptureRecord::decode(key, headers, value).ok()?;
    Some(Entry { topic, record })
}

/// Read the frame at the start of `buf`.
pub(super) fn decode(buf: &[u8]) -> Read {
    let mut c = Cursor(buf);
    let (Some(len), Some(crc)) = (c.u32(), c.take(4)) else {
        return Read::Short;
    };
    let Some(p) = c.take(len) else {
        return Read::Short;
    };
    if crc32fast::hash(p).to_le_bytes() != crc {
        return Read::Corrupt;
    }
    match payload(p) {
        Some(e) => Read::Frame(Box::new(e), HEADER + len),
        None => Read::Corrupt,
    }
}
