//! The local spool: joined records wait here, on disk, until Kafka has
//! acknowledged them, so a bridge restart loses none of them.
//!
//! Records get consecutive sequence numbers. They are appended to segment
//! files named by their first sequence number, with one `fsync` per batch.
//! The producer reads them back in order ([`Spool::unsent`]) and reports
//! each acknowledgement ([`Spool::ack`]); the acknowledged watermark (every
//! record before it is acknowledged) is persisted by [`Spool::checkpoint`],
//! which also deletes segments wholly below it. On [`Spool::open`]
//! everything from the watermark on is sent again, so a crash between an
//! acknowledgement and the next checkpoint repeats records rather than
//! losing them; consumers drop repeats by `request-id`.
//!
//! A frame cut short at the end of the last segment is a write that never
//! finished its `fsync`, so nobody was told it was spooled: recovery
//! truncates it. A bad frame anywhere else is corruption and refuses to
//! open.

mod frame;
mod rollback;

#[cfg(test)]
mod tests;

use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read as _, Seek, SeekFrom, Write as _};
use std::path::{Path, PathBuf};

pub use frame::Entry;
use frame::{HEADER, Read, decode, encode};
use rollback::{Cleanup, Mark};

/// Why the spool refused.
#[derive(Debug, thiserror::Error)]
pub enum SpoolError {
    /// Appending would pass the configured size.
    #[error("the spool is full")]
    Full,
    /// A frame before the tail does not read back.
    #[error("spool segment {0} is corrupt")]
    Corrupt(String),
    /// The file system failed.
    #[error("spool i/o: {0}")]
    Io(#[from] io::Error),
}

/// The spool's bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Options {
    /// A segment rolls over once it reaches this many bytes.
    pub segment_bytes: u64,
    /// Total bytes on disk, at most; an append past it is [`SpoolError::Full`].
    pub max_bytes: u64,
}

#[derive(Debug)]
struct Segment {
    first: u64,
    count: u64,
    len: u64,
    path: PathBuf,
}

/// An open spool directory.
#[derive(Debug)]
pub struct Spool {
    dir: PathBuf,
    options: Options,
    segments: Vec<Segment>,
    writer: Option<File>,
    next: u64,
    acked: u64,
    persisted: u64,
    done: BTreeSet<u64>,
    /// The next record [`Spool::unsent`] returns: segment, offset, sequence.
    cursor: (usize, u64, u64),
    /// File work a failed append's rollback could not finish; retried
    /// before the next append, which waits for it.
    pending: Option<Cleanup>,
    /// Tests only: fail the write of this frame of the next batch after
    /// half of it reached the file, as a disk filling up would.
    #[cfg(test)]
    fail_frame: Option<usize>,
    /// Tests only: fail the next batch's sync after every frame is written.
    #[cfg(test)]
    fail_sync: bool,
    /// Tests only: fail this many cleanups.
    #[cfg(test)]
    fail_cleanups: u32,
}

const ACKED: &str = "acked";

fn segment_name(first: u64) -> String {
    format!("{first:020}.seg")
}

fn sync_dir(dir: &Path) -> io::Result<()> {
    File::open(dir)?.sync_all()
}

/// Count one segment's frames: `(count, bytes of whole frames, whether the
/// file ends on a frame boundary)`.
fn scan(path: &Path) -> io::Result<(u64, u64, bool)> {
    let buf = fs::read(path)?;
    let (mut at, mut count) = (0usize, 0u64);
    while at < buf.len() {
        match decode(&buf[at..]) {
            Read::Frame(_, n) => {
                at += n;
                count += 1;
            }
            Read::Short | Read::Corrupt => return Ok((count, at as u64, false)),
        }
    }
    Ok((count, at as u64, true))
}

impl Spool {
    /// Open (or create) the spool in `dir` and recover it.
    ///
    /// # Errors
    ///
    /// The directory cannot be read or written, or a segment before the
    /// last is corrupt.
    pub fn open(dir: &Path, options: Options) -> Result<Self, SpoolError> {
        fs::create_dir_all(dir)?;
        let mut firsts: Vec<u64> = Vec::new();
        for e in fs::read_dir(dir)? {
            let name = e?.file_name();
            let name = name.to_string_lossy();
            if let Some(first) = name.strip_suffix(".seg").and_then(|n| n.parse().ok()) {
                firsts.push(first);
            }
        }
        firsts.sort_unstable();
        let mut segments = Vec::with_capacity(firsts.len());
        for (i, first) in firsts.iter().copied().enumerate() {
            let path = dir.join(segment_name(first));
            let (count, good, whole) = scan(&path)?;
            if !whole {
                if i + 1 != firsts.len() {
                    return Err(SpoolError::Corrupt(segment_name(first)));
                }
                let f = OpenOptions::new().write(true).open(&path)?;
                f.set_len(good)?;
                f.sync_all()?;
            }
            segments.push(Segment {
                first,
                count,
                len: good,
                path,
            });
        }
        let next = segments.last().map_or(0, |s| s.first + s.count);
        let stored = match fs::read(dir.join(ACKED)) {
            Ok(b) => b.try_into().map_or(0, u64::from_le_bytes),
            Err(e) if e.kind() == io::ErrorKind::NotFound => 0,
            Err(e) => return Err(e.into()),
        };
        let floor = segments.first().map_or(next, |s| s.first);
        let acked = stored.clamp(floor, next);
        let mut spool = Self {
            dir: dir.to_owned(),
            options,
            segments,
            writer: None,
            next,
            acked,
            persisted: stored,
            done: BTreeSet::new(),
            cursor: (0, 0, 0),
            pending: None,
            #[cfg(test)]
            fail_frame: None,
            #[cfg(test)]
            fail_sync: false,
            #[cfg(test)]
            fail_cleanups: 0,
        };
        spool.cursor = spool.position(acked)?;
        Ok(spool)
    }

    /// The segment index, byte offset and sequence of record `seq`.
    fn position(&self, seq: u64) -> io::Result<(usize, u64, u64)> {
        let Some(i) = self.segments.iter().rposition(|s| s.first <= seq) else {
            return Ok((0, 0, seq));
        };
        let s = &self.segments[i];
        let buf = fs::read(&s.path)?;
        let mut at = 0usize;
        for _ in s.first..seq.min(s.first + s.count) {
            if let Read::Frame(_, n) = decode(&buf[at..]) {
                at += n;
            }
        }
        Ok((i, at as u64, seq))
    }

    /// Bytes on disk.
    #[must_use]
    pub fn bytes(&self) -> u64 {
        self.segments.iter().map(|s| s.len).sum()
    }

    /// Records not yet acknowledged.
    #[must_use]
    pub fn unacked(&self) -> u64 {
        self.next - self.acked
    }

    /// The sequence number the next appended record gets.
    #[must_use]
    pub fn next_seq(&self) -> u64 {
        self.next
    }

    /// Append `batch` and `fsync` it. Returns the first record's sequence
    /// number. All or nothing: a full spool takes none of the batch, and a
    /// write or sync that fails part way is rolled back to the last whole
    /// frame before the batch, so the spool reads back exactly what it
    /// acknowledged.
    ///
    /// # Errors
    ///
    /// [`SpoolError::Full`], or the write or sync failed. The batch's
    /// frames are forgotten at once, so nothing reads them. If cutting them
    /// off the file fails too, the next append retries that first and
    /// refuses until it succeeds; a restart meanwhile may send the failed
    /// batch's whole frames again (at least once), and truncates a torn one.
    pub fn append(&mut self, batch: &[Entry]) -> Result<u64, SpoolError> {
        if let Some(c) = self.pending.take()
            && let Err(e) = self.clean(&c)
        {
            self.pending = Some(c);
            return Err(e);
        }
        let frames: Vec<Vec<u8>> = batch.iter().map(encode).collect();
        let size: u64 = frames.iter().map(|f| f.len() as u64).sum();
        if self.bytes() + size > self.options.max_bytes {
            return Err(SpoolError::Full);
        }
        let first = self.next;
        let mark = Mark {
            segments: self.segments.len(),
            last: self.segments.last().map(|s| (s.count, s.len)),
            next: self.next,
        };
        let written = self.write_batch(&frames);
        if let Err(e) = written {
            let c = self.roll_back(&mark);
            if self.clean(&c).is_err() {
                self.pending = Some(c);
            }
            return Err(e);
        }
        Ok(first)
    }

    fn write_frame(&mut self, f: &[u8]) -> Result<(), SpoolError> {
        let roll = self
            .segments
            .last()
            .is_none_or(|s| s.len >= self.options.segment_bytes);
        if roll {
            if let Some(w) = self.writer.take() {
                w.sync_data()?;
            }
            let path = self.dir.join(segment_name(self.next));
            File::create(&path)?;
            sync_dir(&self.dir)?;
            self.segments.push(Segment {
                first: self.next,
                count: 0,
                len: 0,
                path,
            });
        }
        let Some(seg) = self.segments.last_mut() else {
            return Err(SpoolError::Io(io::Error::other("no segment")));
        };
        if self.writer.is_none() {
            self.writer = Some(OpenOptions::new().append(true).open(&seg.path)?);
        }
        if let Some(w) = &mut self.writer {
            w.write_all(f)?;
        }
        seg.len += f.len() as u64;
        seg.count += 1;
        self.next += 1;
        Ok(())
    }

    /// Up to `max` records after the last one returned, in order, with their
    /// sequence numbers. After [`Spool::open`], that starts at the watermark.
    ///
    /// # Errors
    ///
    /// The segment cannot be read, or a spooled frame does not read back.
    pub fn unsent(&mut self, max: usize) -> Result<Vec<(u64, Entry)>, SpoolError> {
        let mut out = Vec::new();
        while out.len() < max && self.cursor.2 < self.next {
            let (i, offset, seq) = self.cursor;
            let Some(seg) = self.segments.get(i) else {
                break;
            };
            if seq >= seg.first + seg.count {
                self.cursor = (i + 1, 0, seq);
                continue;
            }
            let mut f = File::open(&seg.path)?;
            f.seek(SeekFrom::Start(offset))?;
            let mut head = [0u8; HEADER];
            f.read_exact(&mut head)?;
            let len = u64::from(u32::from_le_bytes([head[0], head[1], head[2], head[3]]));
            let mut buf = head.to_vec();
            buf.resize(HEADER + usize::try_from(len).unwrap_or(0), 0);
            f.read_exact(&mut buf[HEADER..])?;
            let Read::Frame(e, n) = decode(&buf) else {
                return Err(SpoolError::Corrupt(segment_name(seg.first)));
            };
            out.push((seq, *e));
            self.cursor = (i, offset + n as u64, seq + 1);
        }
        Ok(out)
    }

    /// Make [`Spool::unsent`] start again at `seq` (not before the
    /// watermark), after a send failed.
    ///
    /// # Errors
    ///
    /// The segment cannot be read.
    pub fn rewind(&mut self, seq: u64) -> Result<(), SpoolError> {
        let seq = seq.clamp(self.acked, self.next);
        if seq < self.cursor.2 {
            self.cursor = self.position(seq)?;
        }
        Ok(())
    }

    /// Kafka acknowledged record `seq`. Acks may come in any order; the
    /// watermark moves over the acknowledged prefix.
    pub fn ack(&mut self, seq: u64) {
        if seq < self.acked || seq >= self.next {
            return;
        }
        self.done.insert(seq);
        while self.done.remove(&self.acked) {
            self.acked += 1;
        }
    }

    /// Persist the watermark and delete segments wholly below it.
    ///
    /// # Errors
    ///
    /// The watermark file cannot be written or a segment removed.
    pub fn checkpoint(&mut self) -> Result<(), SpoolError> {
        if self.acked == self.persisted {
            return Ok(());
        }
        let tmp = self.dir.join("acked.tmp");
        let mut f = File::create(&tmp)?;
        f.write_all(&self.acked.to_le_bytes())?;
        f.sync_all()?;
        fs::rename(&tmp, self.dir.join(ACKED))?;
        sync_dir(&self.dir)?;
        self.persisted = self.acked;
        // Keep the last segment: the writer appends to it.
        let mut removed = 0;
        while self.segments.len() > 1 && self.segments[1].first <= self.acked {
            fs::remove_file(&self.segments[0].path)?;
            self.segments.remove(0);
            removed += 1;
        }
        if removed > 0 {
            self.cursor = self.position(self.cursor.2)?;
        }
        Ok(())
    }
}
