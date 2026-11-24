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
