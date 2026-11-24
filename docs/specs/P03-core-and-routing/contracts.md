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
