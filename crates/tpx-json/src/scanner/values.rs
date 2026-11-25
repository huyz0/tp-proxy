//! The value states: a top-level number or literal, and the fast skip
//! through a top-level array or object.

use super::{Scanner, State};
use crate::ScanError;
use crate::emit::Emit;
use crate::lex::{Scalar, Step, skip_string};
use crate::rules::SourceMap;
use crate::structural::find_structural;

impl<M: SourceMap> Scanner<M> {
    pub(super) fn scalar(
        &mut self,
        chunk: &[u8],
        mut i: usize,
        mut s: Scalar,
        emit: &mut Emit,
    ) -> Result<usize, ScanError> {
        while i < chunk.len() {
            match s.step(chunk[i]) {
                Step::More(next) => s = next,
                Step::End => return self.end_value(chunk, i, emit),
                Step::Bad => return Err(self.invalid(i, "malformed number or literal")),
            }
            i += 1;
        }
        self.state = State::Scalar(s);
        Ok(i)
    }

    /// The fast path: skip through a top-level array or object to its end.
    pub(super) fn nested(
        &mut self,
        chunk: &[u8],
        mut i: usize,
        mut string: bool,
        mut escape: bool,
        emit: &mut Emit,
    ) -> Result<usize, ScanError> {
        while i < chunk.len() {
            if string {
                match skip_string(chunk, i, escape) {
                    Ok(end) => (i, string, escape) = (end, false, false),
                    Err(e) => (i, escape) = (chunk.len(), e),
                }
                continue;
            }
            let Some(k) = find_structural(&chunk[i..]) else {
                i = chunk.len();
                break;
            };
            i += k;
            let Some(&b) = chunk.get(i) else {
                i = chunk.len();
                break;
            };
            i += 1;
            match b {
                b'"' => string = true,
                b'{' | b'[' => {
                    if !self.stack.push(b == b'{') {
                        return Err(self.invalid(i - 1, "nested too deeply"));
                    }
                }
                b'}' | b']' => {
                    if !self.stack.pop(b == b'}') {
                        return Err(self.invalid(i - 1, "mismatched bracket"));
                    }
                    if self.stack.depth() == 0 {
                        return self.end_value(chunk, i, emit);
                    }
                }
                _ => {}
            }
        }
        self.state = State::Nested { string, escape };
        Ok(i)
    }
}
