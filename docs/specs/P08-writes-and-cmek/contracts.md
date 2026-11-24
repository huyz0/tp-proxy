# P08 contracts

What P09 and P11 code against. P08 changes no `tpx-core` contract, the
resolver proto or the capture record.

## The injected member

```rust
// tpx_filter::encryption
pub const WRITE_MEMBER: &str = "encryption";
pub const ASYNC_COPY_MEMBER: &str = "dest_encryption";
pub fn member(kms: &Kms, context_field: &str) -> Box<[u8]>;            // "encryption"
pub fn member_named(name: &str, kms: &Kms, context_field: &str) -> Box<[u8]>;
// tpx_json
impl Rules { pub fn turbopuffer_async_copy() -> Self; } // forbids dest_encryption, encryption, source_api_key; maps source_namespace, copy_from_namespace, branch_from_namespace
```

| Grant | Bytes inserted before the first token after `{` (`dest_encryption` instead of `encryption` on an async copy) |
| --- | --- |
| key and context | `"encryption":{"mode":"customer-managed","key_name":"<key>","<context_field>":{"<k1>":"<v1>",...}}` then `,` unless the object is empty |
| key only (empty context) | `"encryption":{"mode":"customer-managed","key_name":"<key>"}` |
| no `kms` | nothing |

Strings are JSON-escaped by `serde_json`; context keys are in byte order.
The member carries the key name, so nothing logs it: `Debug` on the scanner
and its output shows lengths only (P04).

## `tpx-filter`: body seams

```rust
pub enum BodyStatus { Continue, Buffer, Watermark, Stop }      // Stop: after a local reply (StopIterationNoBuffer)
pub enum BodyPart { Received, Buffered }                       // the SDK's two request body buffers
pub enum Metric { Request { .. }, ResolverLatency(Duration), BodyRefused(ErrorCode) } // BodyRefused: a local reply sent from the body or trailer phase

pub trait EnvoyActions {
    // ...P07's methods...
    fn with_request_body(&mut self, part: BodyPart, f: &mut dyn FnMut(&[&[u8]])); // every slice of the part, in order
    fn replace_request_body(&mut self, part: BodyPart, body: &[u8]);            // drain the whole part, append `body`
}

impl<R: Resolver + 'static> Filter<R> {
    pub fn on_request_headers(&mut self, a: &mut impl EnvoyActions, end_of_stream: bool) -> HeadersStatus;
    pub fn on_request_body(&mut self, a: &mut impl EnvoyActions, end_of_stream: bool) -> BodyStatus;
    pub fn on_request_trailers(&mut self, a: &mut impl EnvoyActions) -> HeadersStatus;
    pub fn on_scheduled(&mut self, a: &mut impl EnvoyActions); // a header miss or a source miss
}
```

`FakeActions` models the two buffers: `received` (the current event's
slices) and `buffered` (what earlier `Buffer` or `Watermark` returns
held), and `forwarded`, the bytes Envoy sent on. `FakeActions::body(&mut
filter, slices, end_of_stream)` plays one body event the way Envoy does.

## `tpx-json`: suspending on a source

```rust
pub trait SourceMap {
    fn physical(&mut self, key: &str, logical: LogicalNamespaceRef<'_>) -> Option<PhysicalNamespace>;
    /// After `physical` returned `None`: true when the answer is not known
    /// yet, so the scanner suspends instead of refusing. Default false.
    fn pending(&self) -> bool { false }
}
impl<M: SourceMap> Scanner<M> {
    pub fn source_map_mut(&mut self) -> &mut M;
}
impl Output<'_> {
    /// `Some(n)`: the scan suspended after the first `n` bytes of the chunk
    /// (the source value is held). Make the answer ready, then feed
    /// `&chunk[n..]` (possibly empty) to finish the value and go on.
    pub fn suspended(&self) -> Option<usize>;
}
```

While suspended, `finish` is an `invalid_body` error: the caller must feed
again first.

## Config

`context_field` (default `encryption_context`) must be non-empty, contain
only ASCII letters, digits and `_`, and not be `mode` or `key_name`.

## Errors

| Condition | Status | Code |
| --- | --- | --- |
| client `encryption` at the top level (or `dest_encryption` on an async copy) | 400 | `encryption_is_managed` |
| top-level `source_api_key` on an async copy | 403 | `source_not_permitted` |
| copy or branch source of another tenant, refused, or not a namespace | 403 | `source_not_permitted` |
| a source in the body without `allow_copy_and_branch` | 403 | `operation_not_permitted` |
| source lookup with the resolver down and nothing cached | 503 | `resolver_unavailable` |
| `content-encoding` other than `identity` on a scanned route | 415 | `compressed_body_not_supported` |
| empty body, not an object, broken structure, a rewritten value over 64 KiB | 400 | `invalid_body` |
