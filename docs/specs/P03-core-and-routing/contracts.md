# P03 contracts

Everything other crates code against. `tpx-core` is a contract: changing a type
or trait here after P03 means every implementation, every fake and an ADR in
one commit ([contracts.md](../../standards/contracts.md)).

## `tpx-core` identifiers

Each is validated once by `parse(&str)` or `TryFrom<String>` and exposes
`as_str()`, `AsRef<str>`, `Display` and a `Debug` that shows the value (none of
these are secrets). Errors are `InvalidId { kind: IdKind, reason: IdReason }`,
which never carries the input.

| Type | Rule |
| --- | --- |
| `LogicalNamespace` | `[A-Za-z0-9-_.]{1,128}`, not `.` or `..` |
| `PhysicalNamespace` | same |
| `ListPrefix` | same; never empty |
| `Region` | same alphabet, 1 to 64 bytes |
| `OperationToken` | same alphabet, 1 to 256 bytes |
| `TenantId` | visible ASCII `!` to `~`, 1 to 256 bytes |

```rust
pub struct InvalidId { pub kind: IdKind, pub reason: IdReason }
pub enum IdReason { Empty, TooLong, InvalidByte, DotSegment }
pub const fn is_namespace_byte(b: u8) -> bool;
// every identifier: pub fn validate(s: &str) -> Result<(), InvalidId>; impl Borrow<str>
pub struct LogicalNamespaceRef<'a>; // validated, borrowed: parse(&'a str), as_str(), to_owned()
// LogicalNamespace::borrowed(&self) -> LogicalNamespaceRef<'_>
```

## Secrets

```rust
pub struct SecretString(/* zeroized on drop */);
impl SecretString {
    pub fn new(value: String) -> Self;
    pub fn from_utf8(bytes: Vec<u8>) -> Result<Self, NotUtf8>; // zeroizes on error
    pub fn expose(&self) -> &str;
    pub fn is_empty(&self) -> bool;
}
pub struct SecretBytes(/* zeroized on drop */);
impl SecretBytes {
    pub fn new(value: Vec<u8>) -> Self;
    pub fn expose(&self) -> &[u8];
    pub fn len(&self) -> usize;
    pub fn is_empty(&self) -> bool;
}
pub const REDACTED: &str = "[redacted]";
```

Both implement `Clone`, `Default`, `From` their owned value, and `Debug` and
`Display` as `[redacted]`. Neither implements `Deref`, `PartialEq`, `Hash` or
serde. Tests compare through a helper function so `expose()` never appears in
an assertion macro.

## Clock

```rust
pub struct Timestamp(u64); // monotonic nanoseconds since the clock's origin
impl Timestamp {
    pub const fn from_nanos(n: u64) -> Self;
    pub const fn as_nanos(self) -> u64;
    pub fn saturating_add(self, d: Duration) -> Self;
    pub const fn saturating_since(self, earlier: Self) -> Duration;
}
pub trait Clock: Send + Sync {
    fn now(&self) -> Timestamp;   // every TTL and deadline
    fn wall(&self) -> SystemTime; // only timestamps people read
}
pub struct SystemClock; // the one real clock, crates/tpx-core/src/clock.rs
pub struct FakeClock;   // new(), at_wall(t), advance(d); never reads the real clock
```

## Routes

```rust
pub enum Route { // exhaustive on purpose
    Write, AsyncCopy, Query, ExplainQuery, DeleteNamespace, GetSchema, UpdateSchema,
    GetMetadata, PatchMetadata, HintCacheWarm, Recall, PollOperation, List,
}
impl Route {
    pub const ALL: [Self; 13];
    pub const fn as_str(self) -> &'static str;    // snake_case, stable
    pub const fn has_namespace(self) -> bool;     // all but List
    pub const fn is_captured(self) -> bool;       // Write, AsyncCopy, DeleteNamespace, UpdateSchema, PatchMetadata
    pub const fn scans_body(self) -> bool;        // Write, AsyncCopy
    pub const fn maps_response(self) -> bool;     // GetMetadata, List
}
```

## Grants

```rust
pub enum Credential { SecretRef(String), ApiKey(SecretString) }
pub enum KmsProvider { Aws, Gcp } // UNSPECIFIED is refused at decode
pub struct Kms; // private fields; Debug hides key_name and context values
impl Kms {
    pub fn new(provider: KmsProvider, key_name: String,
               encryption_context: BTreeMap<String, String>) -> Result<Self, EmptyKeyName>;
    pub fn provider(&self) -> KmsProvider;
    pub fn key_name(&self) -> &str;
    pub fn encryption_context(&self) -> &BTreeMap<String, String>;
}
#[derive(Default)] // zero value permits none of the governed routes
pub struct Permissions {
    pub allow_delete_namespace: bool, // DeleteNamespace
    pub allow_patch_metadata: bool,   // PatchMetadata
    pub allow_copy_and_branch: bool,  // AsyncCopy, and copy or branch in a Write body (P08)
    pub allow_recall: bool,           // Recall
}
impl Permissions {
    pub const ALL: Self;
    pub const fn permits(&self, route: Route) -> bool;
}
pub struct Grant {
    pub physical_namespace: Option<PhysicalNamespace>, // None only for List
    pub list_prefix: Option<ListPrefix>,               // None: cannot serve List
    pub region: Region,
    pub upstream: Credential,
    pub kms: Option<Kms>,
    pub permissions: Permissions,
    pub ttl: Duration,
}
impl Grant {
    pub fn physical_for(&self, route: Route) -> Result<&PhysicalNamespace, GrantDefect>;
    pub fn list_prefix(&self) -> Result<&ListPrefix, GrantDefect>;
    pub fn validate(&self) -> Result<(), GrantDefect>; // physical starts with list prefix
}
```

## Resolver

```rust
pub struct Header { pub name: Box<str>, pub value: SecretBytes } // name lowercased
pub struct ResolveRequest {
    pub headers: Vec<Header>,
    pub logical_namespace: Option<LogicalNamespace>, // None for List
    pub route: Route,
    pub request_id: Option<String>,
}
pub struct KeyHeaders; // lowercased, sorted, deduplicated, never empty
impl KeyHeaders {
    pub const PSEUDO: [&'static str; 4] = [":authority", ":method", ":path", ":scheme"];
    pub fn new<I: IntoIterator<Item = S>, S: AsRef<str>>(names: I) -> Result<Self, KeyHeadersError>;
    pub fn names(&self) -> &[Box<str>];
}
pub enum KeyHeadersError { Empty, InvalidName }
pub struct Fingerprint([u8; 32]); // from_bytes, as_bytes; Debug shows 4 bytes
pub struct Resolved {
    pub tenant: TenantId,
    pub key_headers: KeyHeaders,
    pub fingerprint_ttl: Duration,
    pub grant: Grant,
}
pub enum Refusal { Unauthenticated, PermissionDenied, NotFound, InvalidArgument }
pub enum Unavailable { DeadlineExceeded, NotConnected, Status(i32) }
pub enum GrantDefect {
    Id(InvalidId), KeyHeaders(KeyHeadersError), MissingPhysicalNamespace, MissingListPrefix,
    MissingCredential, ApiKeyNotUtf8, KmsProviderUnspecified, EmptyKmsKeyName,
    PhysicalOutsidePrefix,
}
pub enum ResolveError { Refused(Refusal), Unavailable(Unavailable), InvalidGrant(GrantDefect) }
impl ResolveError {
    pub const fn code(&self) -> ErrorCode; // TenantRefused, ResolverUnavailable, InvalidGrant
    pub const fn is_cacheable(&self) -> bool; // refusals only
}
pub trait Resolver: Send + Sync {
    fn resolve(&self, req: ResolveRequest)
        -> impl Future<Output = Result<Resolved, ResolveError>> + Send;
}
```

No error variant carries request data or a resolver's message, so every
error is safe to log.

## Error codes

```rust
pub enum ErrorCode {
    RouteNotSupported,          // 404
    TenantRefused,              // 403
    ResolverUnavailable,        // 503
    OperationNotPermitted,      // 403
    EncryptionIsManaged,        // 400
    SourceNotPermitted,         // 403
    CompressedBodyNotSupported, // 415
    InvalidBody,                // 400
    InvalidGrant,               // 502
    UpstreamResponseInvalid,    // 502, added in P07 (ADR 0023)
}
impl ErrorCode {
    pub const ALL: [Self; 10];
    pub const fn status(self) -> u16;
    pub const fn as_str(self) -> &'static str;  // the code, e.g. "tenant_refused"
    pub const fn message(self) -> &'static str; // fixed text, never request data
}
```

## `tpx-route`

```rust
#[derive(Clone, Copy)]
pub struct Classified<'a> {
    pub route: Route,
    pub namespace: Option<LogicalNamespaceRef<'a>>, // None only for List
    pub operation: Option<&'a str>,                  // validated token, PollOperation only
}
/// `path` is `:path` with its query. None means a local 404. Allocates nothing.
pub fn classify<'a>(method: &str, path: &'a str) -> Option<Classified<'a>>;
```

Matching is exact and case-sensitive on method and segments, with no
decoding. A `%`, `.` or `..` as a namespace, an empty segment, a trailing
slash, a `#` or an extra segment gives `None`. `GetMetadata` is accepted on
`/v1/` and `/v2/`.

```rust
/// Replace the namespace segment; the query is copied byte for byte.
/// None for List or a path without the classified shape.
pub fn rewrite_path(route: Route, path: &str, physical: &PhysicalNamespace) -> Option<String>;
/// `prefix=<tenant><client raw value>` first, then every other parameter.
pub fn scope_list_query(query: Option<&str>, prefix: &ListPrefix) -> String;
/// `/v1/namespaces?<scoped query>`, or None if `path` is not the list path.
pub fn rewrite_list_path(path: &str, prefix: &ListPrefix) -> Option<String>;
```

Parameter names are compared after percent-decoding, so `pr%65fix=` is a
prefix; `&` and `;` both separate; the first client `prefix` wins and the rest
are dropped. The upstream query always has exactly one `prefix`.

```rust
pub enum MapError { InvalidBody }
/// 2xx list body: strip the prefix from each id, drop ids outside it.
/// Accepts {"namespaces":[{"id":..}],..} and a bare array.
pub fn map_list_response(body: &[u8], prefix: &ListPrefix) -> Result<Vec<u8>, MapError>;
/// 2xx metadata body: borrowed and unparsed unless it mentions the physical
/// name or the prefix; then `id`, `namespace` and `*_namespace` string values
/// map back to logical names.
pub fn map_metadata_response<'b>(body: &'b [u8], physical: &PhysicalNamespace,
    logical: LogicalNamespaceRef<'_>, prefix: Option<&ListPrefix>) -> Result<Cow<'b, [u8]>, MapError>;
```

The filter calls these on 2xx responses only; errors pass through untouched.
On `MapError` for a list, the filter must not forward the unmapped body,
since it may hold other tenants' ids.

```rust
pub const CONTENT_TYPE: &str = "application/json";
pub struct LocalReply { pub status: u16, pub content_type: &'static str, pub body: &'static str }
/// {"status":"error","error":"<code>: <message>"}, a compile-time constant.
pub const fn local_reply(code: ErrorCode) -> LocalReply;
```

## `cargo xtask bench`

Builds `crates/tpx-bench/benches/instructions.rs` in the release profile and
runs each case under `valgrind --tool=cachegrind --cache-sim=no` at 0 and at
1,000 iterations; the difference over 1,000 is the per-call count. It writes
`crates/tpx-bench/baselines/instructions.json`:

```json
{ "cases": { "classify_query": 496, ... }, "iterations": 1000,
  "rustc": "rustc 1.97.0 ...", "tool": "cachegrind --cache-sim=no",
  "unit": "instructions per call", "valgrind": "valgrind-3.22.0" }
```

The bench binary takes `<case> <iterations>` or `--list`. A later phase adds a
case by adding a row to `CASES` there and its name to its gate's
`Check::Benches`. P03 records counts and sets no budget; P07 sets the first. The gate checks
only that each case has a count; a phase that judges a budget re-measures.
