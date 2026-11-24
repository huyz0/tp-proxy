# P05 contracts

## The proto

`proto/tpx/resolver/v1/resolver.proto`, frozen (ADR 0020,
[contracts.md](../../standards/contracts.md)). The text is the architecture's;
the `Route` enum is numbered `WRITE = 1`, `QUERY = 2`, then the route table in
order through `LIST = 13`.

## `tpx-resolver`

```rust
pub mod proto; // generated: messages, tenant_resolver_client, tenant_resolver_server

pub fn encode_request(req: ResolveRequest) -> proto::ResolveRequest; // header values over a zeroizing owner
pub fn decode_request(req: proto::ResolveRequest) -> Result<ResolveRequest, DecodeRequestError>;
pub fn decode_response(resp: proto::ResolveResponse, route: Route) -> Result<Resolved, ResolveError>;
pub fn map_status(code: tonic::Code) -> ResolveError;
pub const fn route_to_proto(route: Route) -> proto::Route;
pub fn route_from_proto(value: i32) -> Option<Route>;
```

`decode_response` returns `ResolveError::InvalidGrant(GrantDefect)` for every
rejection, and runs `Grant::validate`. A namespace route needs a physical
namespace and `List` needs a list prefix, so a grant that passes decode always
serves the route it was asked for.

The client is filled in by P05.3.

## `tpx-testkit`

`FakeResolver`, filled in by P05.5.

## `tpx-mock-resolver`

Filled in by P05.4.
