//! A held source value: rewritten through the map, or the scan suspends
//! on it until the map can answer (P08).

use super::Scanner;
use crate::ScanError;
use crate::emit::Emit;
use crate::rules::SourceMap;
use crate::source;

impl<M: SourceMap> Scanner<M> {
    /// Rewrite the held value and emit it at chunk index `at`, or suspend
    /// there when the map is still waiting for the answer.
    pub(super) fn rewrite_held(
        &mut self,
        chunk: &[u8],
        at: usize,
        emit: &mut Emit,
    ) -> Result<(), ScanError> {
        match source::rewrite(
            &self.key,
            &self.held,
            self.value_start,
            &mut self.map,
            &mut self.scratch,
        ) {
            Ok(()) => {
                self.suspended = false;
                emit.insert(chunk, &mut self.out, at, &self.scratch);
                emit.resume(at);
                Ok(())
            }
            Err(ScanError::SourceNotPermitted { .. }) if self.map.pending() => {
                self.suspended = true;
                self.stop = Some(at);
                Ok(())
            }
            Err(e) => Err(e),
        }
    }
}
