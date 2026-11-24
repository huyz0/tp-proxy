//! The scanner: a state machine over the top level of one JSON object, fed a
//! chunk at a time.
//!
//! The top level is checked strictly: an object, string keys (unescaped and
//! validated), colons, commas, numbers and literals, nothing after the closing
//! brace. Top-level string values are only delimited, like strings inside
//! values. Inside a top-level
//! array or object the scanner only tracks strings and brackets, which is all
//! it needs to find where the value ends. It skips those bytes eight at a time
//! and leaves their grammar to turbopuffer, which refuses a malformed body
//! anyway (ADR 0021).

use std::fmt;
use std::sync::Arc;

use crate::ScanError;
use crate::emit::Emit;
use crate::lex::{Scalar, Stack, decode_key, is_ws, skip_string};
use crate::output::{KeyRecord, Output, Span};
use crate::rules::{KEY_CAP, NoSources, REWRITE_VALUE_CAP, Rules, SourceMap};

mod held;
mod values;

/// Where the scanner is in the top-level object.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// Before the opening brace.
    Start,
    /// After the opening brace: a key or the closing brace.
    Open,
    /// After a comma: a key.
    KeyNext,
    /// Inside a top-level key.
    Key { escape: bool },
    /// After a key: the colon.
    Colon,
    /// After the colon: a value.
    Value,
    /// Inside a top-level string value.
    Str { escape: bool },
    /// Inside a top-level number or literal.
    Scalar(Scalar),
    /// Inside a top-level array or object; the depth is in the stack.
    Nested { string: bool, escape: bool },
    /// After a value: a comma or the closing brace.
    Next,
    /// After the closing brace: only whitespace.
    Done,
}

/// An incremental scanner over one request body. Feed each chunk as it
/// arrives, forward what [`Scanner::feed`] returns, and call
/// [`Scanner::finish`] at the end of the stream. Memory is bounded by the
/// caps, not the body: nothing is buffered except a key being compared or a
/// value being rewritten.
pub struct Scanner<M = NoSources> {
    rules: Arc<Rules>,
    insert: Option<Box<[u8]>>,
    map: M,
    state: State,
    stack: Stack,
    offset: u64,
    /// Chunk index where the key or held value being captured resumes.
    mark: usize,
    key_raw: Vec<u8>,
    key: String,
    rewriting: bool,
    holding: bool,
    held: Vec<u8>,
    value_start: u64,
    out: Vec<u8>,
    scratch: Vec<u8>,
    names: String,
    keys: Vec<KeyRecord>,
    failed: Option<ScanError>,
    /// A held source value waits on the map's answer.
    suspended: bool,
    /// Where in the current chunk the scan stopped to suspend.
    stop: Option<usize>,
}

/// Shows the scanner's position only. The insertion carries the tenant's key
/// name and a held value may carry a `source_api_key`, so no buffer is shown.
impl<M> fmt::Debug for Scanner<M> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Scanner")
            .field("state", &self.state)
            .field("depth", &self.stack.depth())
            .field("offset", &self.offset)
            .field("inserting", &self.insert.is_some())
            .field("holding", &self.held.len())
            .field("failed", &self.failed)
            .field("suspended", &self.suspended)
            .finish_non_exhaustive()
    }
}

impl Scanner<NoSources> {
    /// A scanner that enforces `rules` and inserts nothing.
    #[must_use]
    pub fn new(rules: Arc<Rules>) -> Self {
        Self::with(rules, None, NoSources)
    }
}

impl<M: SourceMap> Scanner<M> {
    /// A scanner that enforces `rules`, maps rewritten sources through `map`,
    /// and, when `insert` is set, inserts it as the object's first member.
    /// `insert` is a member without a trailing comma, such as
    /// `"encryption":{...}`; the scanner adds the comma unless the object is
    /// empty. It goes in before the first token after the opening brace. An
    /// empty `insert` inserts nothing.
    pub fn with(rules: Arc<Rules>, insert: Option<Box<[u8]>>, map: M) -> Self {
        Self {
            rules,
            insert: insert.filter(|i| !i.is_empty()),
            map,
            state: State::Start,
            stack: Stack::new(),
            offset: 0,
            mark: 0,
            key_raw: Vec::new(),
            key: String::new(),
            rewriting: false,
            holding: false,
            held: Vec::new(),
            value_start: 0,
            out: Vec::new(),
            scratch: Vec::new(),
            names: String::new(),
            keys: Vec::new(),
            failed: None,
            suspended: false,
            stop: None,
        }
    }

    /// The source map, to hand it an answer while the scan is suspended.
    pub fn source_map_mut(&mut self) -> &mut M {
        &mut self.map
    }

    /// Whether the scan is suspended on a source the map could not answer
    /// yet ([`SourceMap::pending`]). Feed again, possibly an empty chunk,
    /// once the map can.
    #[must_use]
    pub const fn is_suspended(&self) -> bool {
        self.suspended
    }

    /// Scan the next chunk of the body.
    ///
    /// When the map cannot answer a source yet, the scan suspends at the end
    /// of that value and [`Output::suspended`] says how much of the chunk it
    /// consumed; feed the rest, possibly empty, once the map can answer.
    ///
    /// # Errors
    ///
    /// The first violation found; every later call returns it again.
    pub fn feed<'s>(&'s mut self, chunk: &'s [u8]) -> Result<Output<'s>, ScanError> {
        if let Some(e) = &self.failed {
            return Err(e.clone());
        }
        self.names.clear();
        self.keys.clear();
        self.mark = 0;
        self.stop = None;
        let mut emit = Emit::new(self.holding || self.suspended);
        let scanned = if self.suspended {
            self.rewrite_held(chunk, 0, &mut emit)
        } else {
            Ok(())
        };
        if let Err(e) = scanned.and_then(|()| self.scan(chunk, &mut emit)) {
            self.failed = Some(e.clone());
            return Err(e);
        }
        let consumed = self.stop.unwrap_or(chunk.len());
        self.offset += consumed as u64;
        let (bytes, unchanged) = emit.finish(chunk, &mut self.out);
        Ok(Output {
            bytes,
            unchanged,
            names: &self.names,
            keys: &self.keys,
            suspended: self.stop,
        })
    }

    /// End of the body: it must have been one complete object.
    ///
    /// # Errors
    ///
    /// The error of an earlier chunk, or [`ScanError::InvalidBody`] when the
    /// body ended early.
    pub fn finish(&mut self) -> Result<(), ScanError> {
        if let Some(e) = &self.failed {
            return Err(e.clone());
        }
        if self.state == State::Done && !self.suspended {
            return Ok(());
        }
        let reason = if self.suspended {
            "body ended with a source unresolved"
        } else if self.state == State::Start {
            "body is empty"
        } else {
            "body ended inside the object"
        };
        let e = self.invalid(0, reason);
        self.failed = Some(e.clone());
        Err(e)
    }

    fn invalid(&self, i: usize, reason: &'static str) -> ScanError {
        ScanError::InvalidBody {
            offset: self.offset + i as u64,
            reason,
        }
    }

    fn scan(&mut self, chunk: &[u8], emit: &mut Emit) -> Result<(), ScanError> {
        let mut i = 0;
        while i < chunk.len() && self.stop.is_none() {
            i = match self.state {
                State::Nested { string, escape } => self.nested(chunk, i, string, escape, emit)?,
                State::Key { escape } => self.key_bytes(chunk, i, escape)?,
                State::Str { escape } => match skip_string(chunk, i, escape) {
                    Ok(end) => self.end_value(chunk, end, emit)?,
                    Err(escape) => {
                        self.state = State::Str { escape };
                        chunk.len()
                    }
                },
                State::Scalar(s) => self.scalar(chunk, i, s, emit)?,
                _ => self.structural(chunk, i, emit)?,
            };
        }
        if matches!(self.state, State::Key { .. }) {
            let from = self.mark;
            self.capture_key(&chunk[from..])?;
        }
        if self.holding {
            let from = self.mark;
            self.hold(&chunk[from..])?;
        }
        Ok(())
    }

    /// One byte of the top-level grammar outside keys and values.
    fn structural(&mut self, chunk: &[u8], i: usize, emit: &mut Emit) -> Result<usize, ScanError> {
        let b = chunk[i];
        if is_ws(b) {
            return Ok(i + 1);
        }
        self.state = match (self.state, b) {
            (State::Start, b'{') => State::Open,
            (State::Start, _) => return Err(self.invalid(i, "body is not a JSON object")),
            (State::Open, _) => {
                if let Some(ins) = self.insert.take() {
                    emit.insert(chunk, &mut self.out, i, &ins);
                    if b != b'}' {
                        emit.insert(chunk, &mut self.out, i, b",");
                    }
                }
                match b {
                    b'"' => self.begin_key(i),
                    b'}' => State::Done,
                    _ => return Err(self.invalid(i, "expected a key or `}`")),
                }
            }
            (State::KeyNext, b'"') => self.begin_key(i),
            (State::KeyNext, _) => return Err(self.invalid(i, "expected a key")),
            (State::Colon, b':') => State::Value,
            (State::Colon, _) => return Err(self.invalid(i, "expected `:`")),
            (State::Value, _) => return self.begin_value(chunk, i, emit),
            (State::Next, b',') => State::KeyNext,
            (State::Next, b'}') => State::Done,
            (State::Next, _) => return Err(self.invalid(i, "expected `,` or `}`")),
            _ => return Err(self.invalid(i, "bytes after the closing brace")),
        };
        Ok(i + 1)
    }

    fn begin_key(&mut self, i: usize) -> State {
        self.key_raw.clear();
        self.mark = i + 1;
        State::Key { escape: false }
    }

    fn capture_key(&mut self, bytes: &[u8]) -> Result<(), ScanError> {
        if self.key_raw.len() + bytes.len() > KEY_CAP {
            return Err(self.invalid(0, "top-level key is too long"));
        }
        self.key_raw.extend_from_slice(bytes);
        Ok(())
    }

    fn key_bytes(&mut self, chunk: &[u8], i: usize, escape: bool) -> Result<usize, ScanError> {
        let end = match skip_string(chunk, i, escape) {
            Ok(end) => end,
            Err(escape) => {
                self.state = State::Key { escape };
                return Ok(chunk.len());
            }
        };
        let raw: &[u8] = if self.key_raw.is_empty() {
            &chunk[self.mark..end - 1]
        } else {
            self.capture_key(&chunk[self.mark..end - 1])?;
            &self.key_raw
        };
        if raw.len() > KEY_CAP {
            return Err(self.invalid(i, "top-level key is too long"));
        }
        if let Err(reason) = decode_key(raw, &mut self.key) {
            return Err(self.invalid(i, reason));
        }
        if let Some(key) = self.rules.forbidden(&self.key) {
            return Err(ScanError::ForbiddenKey { key: key.into() });
        }
        self.rewriting = self.rules.rewrites(&self.key);
        self.state = State::Colon;
        Ok(end)
    }

    fn begin_value(&mut self, chunk: &[u8], i: usize, emit: &mut Emit) -> Result<usize, ScanError> {
        let b = chunk[i];
        self.value_start = self.offset + i as u64;
        if self.rewriting {
            emit.pause(chunk, &mut self.out, i);
            self.held.clear();
            self.holding = true;
            self.mark = i;
        }
        self.state = match b {
            b'"' => State::Str { escape: false },
            b'{' | b'[' => {
                self.stack.push(b == b'{');
                State::Nested {
                    string: false,
                    escape: false,
                }
            }
            _ => match Scalar::start(b) {
                Some(s) => State::Scalar(s),
                None => return Err(self.invalid(i, "expected a value")),
            },
        };
        Ok(i + 1)
    }

    fn hold(&mut self, bytes: &[u8]) -> Result<(), ScanError> {
        if self.held.len() + bytes.len() > REWRITE_VALUE_CAP {
            return Err(ScanError::ValueTooLarge {
                key: self.key.as_str().into(),
                cap: REWRITE_VALUE_CAP,
            });
        }
        self.held.extend_from_slice(bytes);
        Ok(())
    }

    /// The value that began at `value_start` ends before chunk index `end`.
    fn end_value(&mut self, chunk: &[u8], end: usize, emit: &mut Emit) -> Result<usize, ScanError> {
        let start = self.names.len();
        self.names.push_str(&self.key);
        self.keys.push(KeyRecord {
            name: (start, self.names.len()),
            value: Span {
                start: self.value_start,
                end: self.offset + end as u64,
            },
        });
        self.rewriting = false;
        self.state = State::Next;
        if self.holding {
            let from = self.mark;
            self.hold(&chunk[from..end])?;
            self.holding = false;
            self.rewrite_held(chunk, end, emit)?;
        }
        Ok(end)
    }
}
