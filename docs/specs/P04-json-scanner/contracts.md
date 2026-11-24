# P04 contracts

What P08 and P10 code against. `tpx-json` is not `tpx-core`, so changing these
needs the callers updated in the same commit but no ADR.

```rust
pub const REWRITE_VALUE_CAP: usize = 64 * 1024; // bytes held to rewrite one value
pub const KEY_CAP: usize = 1024;                // raw bytes of one top-level key
pub const MAX_DEPTH: usize = 512;               // nesting inside one value

pub struct Rules; // shared by every stream, behind an Arc
impl Rules {
    pub fn new(forbid: &[&str], rewrite: &[&str]) -> Self;
    pub fn turbopuffer_write() -> Self; // forbid encryption; rewrite copy_ and branch_from_namespace
}

pub trait SourceMap {
    fn physical(&mut self, key: &str, logical: LogicalNamespaceRef<'_>) -> Option<PhysicalNamespace>;
}
impl<F: FnMut(&str, LogicalNamespaceRef<'_>) -> Option<PhysicalNamespace>> SourceMap for F {}
pub struct NoSources; // refuses every source

pub struct Scanner<M = NoSources>;
impl Scanner<NoSources> { pub fn new(rules: Arc<Rules>) -> Self; }
impl<M: SourceMap> Scanner<M> {
    /// `insert` is one member, `"key":value`, with no trailing comma.
    pub fn with(rules: Arc<Rules>, insert: Option<Box<[u8]>>, map: M) -> Self;
    pub fn feed<'s>(&'s mut self, chunk: &'s [u8]) -> Result<Output<'s>, ScanError>;
    pub fn finish(&mut self) -> Result<(), ScanError>;
}

pub struct Output<'a>;
impl<'a> Output<'a> {
    pub fn bytes(&self) -> &'a [u8];       // forward these now
    pub fn is_unchanged(&self) -> bool;    // bytes() is the chunk itself
    pub fn keys(&self) -> impl Iterator<Item = TopLevelKey<'a>>;
}
pub struct TopLevelKey<'a> { pub name: &'a str, pub value: Span }
pub struct Span { pub start: u64, pub end: u64 } // offsets in the body as received

pub enum ScanError {
    InvalidBody { offset: u64, reason: &'static str }, // invalid_body
    ForbiddenKey { key: Box<str> },                     // encryption_is_managed
    ValueTooLarge { key: Box<str>, cap: usize },        // invalid_body
    SourceNotPermitted { key: Box<str> },               // source_not_permitted
}
impl ScanError { pub const fn code(&self) -> ErrorCode; }
```

## Guarantees

- For a body `serde_json` accepts as an object whose top-level keys are within
  `KEY_CAP` and whose nesting is within `MAX_DEPTH`, with no insertion and no
  rewritten keys, the concatenated output equals the input, whatever the
  chunking.
- With an insertion, the output equals the input with the member and, unless
  the object is empty, a comma inserted before the first token after the
  opening brace.
- A key event fires for each top-level member exactly once, in body order,
  when its value ends; never for a key inside a nested value or a string.
- A forbidden key is reported in the `feed` that completes the key, before its
  value is read.
- The bytes of a rewritten value are never forwarded as sent; only the
  rewritten form is.
- No error variant carries a value, a namespace or a credential.
