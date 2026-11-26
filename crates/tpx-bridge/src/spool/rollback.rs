//! Rolling a failed append back to the last whole frame (P14, C2 of the
//! review): a write or sync that fails part way must leave the spool
//! reading back exactly what it acknowledged.

use std::fs::{self, OpenOptions};
use std::io;
#[cfg(test)]
use std::io::Write as _;
use std::path::PathBuf;

use super::{Spool, SpoolError, sync_dir};

/// File work left by a rollback: segments to delete, and the last
/// segment's length before the batch.
#[derive(Debug)]
pub(super) struct Cleanup {
    remove: Vec<PathBuf>,
    truncate: Option<(PathBuf, u64)>,
}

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
        #[cfg(test)]
        if std::mem::take(&mut self.fail_sync) {
            return Err(SpoolError::Io(io::Error::from(io::ErrorKind::StorageFull)));
        }
        if let Some(w) = &self.writer {
            w.sync_data()?;
        }
        Ok(())
    }

    /// Undo a failed batch in memory: forget its frames and the segments
    /// it opened, and say what must be cut off the files. Nothing can fail
    /// here, so the reader never sees the batch, whatever the disk does.
    /// The cursor stays valid: it never passes the batch's first record.
    pub(super) fn roll_back(&mut self, mark: &Mark) -> Cleanup {
        self.writer = None;
        let mut remove = Vec::new();
        while self.segments.len() > mark.segments {
            if let Some(seg) = self.segments.pop() {
                remove.push(seg.path);
            }
        }
        let mut truncate = None;
        if let (Some(seg), Some((count, len))) = (self.segments.last_mut(), mark.last) {
            seg.count = count;
            seg.len = len;
            truncate = Some((seg.path.clone(), len));
        }
        self.next = mark.next;
        Cleanup { remove, truncate }
    }

    /// Cut a rolled-back batch off the files.
    pub(super) fn clean(&mut self, c: &Cleanup) -> Result<(), SpoolError> {
        #[cfg(test)]
        if self.fail_cleanups > 0 {
            self.fail_cleanups -= 1;
            return Err(SpoolError::Io(io::Error::from(io::ErrorKind::StorageFull)));
        }
        for path in &c.remove {
            match fs::remove_file(path) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        if let Some((path, len)) = &c.truncate {
            let f = OpenOptions::new().write(true).open(path)?;
            f.set_len(*len)?;
            f.sync_all()?;
        }
        sync_dir(&self.dir)?;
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
