//! Rolling a failed append back to the last whole frame (P14, C2 of the
//! review): a write or sync that fails part way must leave the spool
//! reading back exactly what it acknowledged.

use std::fs::{self, OpenOptions};
use std::io;
#[cfg(test)]
use std::io::Write as _;

use super::{Spool, SpoolError, sync_dir};

/// What a batch may have to be rolled back to.
pub(super) struct Mark {
    pub(super) segments: usize,
    pub(super) last: Option<(u64, u64)>,
    pub(super) next: u64,
}

impl Spool {
    pub(super) fn write_batch(&mut self, frames: &[Vec<u8>]) -> Result<(), SpoolError> {
        for (i, f) in frames.iter().enumerate() {
            self.before_frame(i, f)?;
            self.write_frame(f)?;
        }
        if let Some(w) = &self.writer {
            w.sync_data()?;
        }
        Ok(())
    }

    /// Undo a failed batch: drop segments it created, cut the last one back
    /// to its length before it, and forget its frames. The writer is
    /// reopened on the next append.
    pub(super) fn roll_back(&mut self, mark: &Mark) -> Result<(), SpoolError> {
        self.writer = None;
        while self.segments.len() > mark.segments {
            if let Some(seg) = self.segments.pop() {
                match fs::remove_file(&seg.path) {
                    Ok(()) => {}
                    Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                    Err(e) => return Err(e.into()),
                }
            }
        }
        if let (Some(seg), Some((count, len))) = (self.segments.last_mut(), mark.last) {
            let f = OpenOptions::new().write(true).open(&seg.path)?;
            f.set_len(len)?;
            f.sync_all()?;
            seg.count = count;
            seg.len = len;
        }
        sync_dir(&self.dir)?;
        self.next = mark.next;
        let at = self.cursor.2.min(self.next);
        self.cursor = self.position(at)?;
        Ok(())
    }

    #[cfg(not(test))]
    #[allow(clippy::unused_self, clippy::unnecessary_wraps)] // the test build fails here
    const fn before_frame(&self, _: usize, _: &[u8]) -> Result<(), SpoolError> {
        Ok(())
    }

    /// Tests only: fail frame `i` of the batch after half of it is written.
    #[cfg(test)]
    fn before_frame(&mut self, i: usize, f: &[u8]) -> Result<(), SpoolError> {
        if self.fail_frame.take_if(|n| *n == i).is_none() {
            return Ok(());
        }
        let roll = self
            .segments
            .last()
            .is_none_or(|s| s.len >= self.options.segment_bytes);
        if roll {
            // Let write_frame make the segment, then tear the frame in it.
            self.write_frame(&[])?;
            if let Some(seg) = self.segments.last_mut() {
                seg.count -= 1;
            }
            self.next -= 1;
        }
        self.write_frame_bytes(&f[..f.len() / 2])?;
        Err(SpoolError::Io(io::Error::from(io::ErrorKind::StorageFull)))
    }

    /// Tests only: write part of a frame, as a failing disk leaves it.
    #[cfg(test)]
    fn write_frame_bytes(&mut self, part: &[u8]) -> Result<(), SpoolError> {
        if let Some(seg) = self.segments.last()
            && self.writer.is_none()
        {
            self.writer = Some(OpenOptions::new().append(true).open(&seg.path)?);
        }
        if let Some(w) = &mut self.writer {
            w.write_all(part)?;
        }
        Ok(())
    }
}
