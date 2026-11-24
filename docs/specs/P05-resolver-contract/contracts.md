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
pub fn encode_response(r: &Resolved) -> proto::ResolveResponse; // the inverse, for Rust resolvers
pub fn map_status(code: tonic::Code) -> ResolveError;
pub const fn route_to_proto(route: Route) -> proto::Route;
pub fn route_from_proto(value: i32) -> Option<Route>;
```

`decode_response` returns `ResolveError::InvalidGrant(GrantDefect)` for every
rejection, and runs `Grant::validate`. A namespace route needs a physical
namespace and `List` needs a list prefix, so a grant that passes decode always
serves the route it was asked for.

```rust
pub const DEFAULT_DEADLINE: Duration;        // 50 ms
pub const DEFAULT_BACKOFF_INITIAL: Duration; // 10 ms
pub const DEFAULT_BACKOFF_MAX: Duration;     // 1 s

pub struct ResolverConfig { pub socket: PathBuf, pub deadline: Duration,
                            pub backoff_initial: Duration, pub backoff_max: Duration }
impl ResolverConfig { pub fn new(socket: impl Into<PathBuf>) -> Self; } // defaults

pub enum StartError { NoRuntime }

#[derive(Clone)] // clones share one channel
pub struct GrpcResolver;
impl GrpcResolver {
    pub fn start(config: ResolverConfig, clock: Arc<dyn Clock>) -> Result<Self, StartError>;
}
impl Resolver for GrpcResolver; // never connects in start; per-call deadline
```

A call's outcome:

| What happened | Result |
| --- | --- |
| OK answer that decodes | `Ok(Resolved)` |
| OK answer that does not | `InvalidGrant(defect)` |
| refusal status | `Refused(..)` |
| deadline passed | `Unavailable(DeadlineExceeded)` |
| no socket, connect failed, backing off, `UNAVAILABLE` | `Unavailable(NotConnected)` |
| any other status | `Unavailable(Status(code))` |

## `tpx-testkit`

```rust
#[derive(Default)]
pub struct FakeResolver;
impl FakeResolver {
    pub fn new() -> Self;
    pub fn calls(&self) -> u64;        // every call, refusals included
    pub fn reset(&self);
    pub fn set_down(&self, down: bool); // down: Unavailable(NotConnected) at once
}
impl Resolver for FakeResolver; // answers from prefix_plan; slow- sleeps on Tokio time
```

## The mock's behaviour (`tpx_testkit::resolver`)

```rust
pub const TENANT_HEADER: &str = "x-tenant";
pub const MOCK_SECRET_REF: &str = "tpuf-local";
pub const MOCK_TTL: Duration; // 60 s
pub struct Plan { pub delay: Duration, pub outcome: Result<Resolved, ResolveError> }
pub fn prefix_plan(req: &ResolveRequest) -> Plan;
```

The table is in the module docs: `refuse-*`, `boom-*`, `slow-<ms>-*`,
`nokms-*`, `noctx-*`, otherwise the full grant `t_<tenant>__<logical>`.

## `tpx-mock-resolver`

```text
tpx-mock-resolver [--socket PATH] [--calls-addr HOST:PORT]
  defaults: /run/tpx/resolver.sock and 0.0.0.0:9901
GET    /_mock/calls  -> 200 {"calls":N}
DELETE /_mock/calls  -> 200 {"calls":0}
```

Exit 2 on a bad argument, 1 if a listener cannot be bound; SIGTERM and
Ctrl-C exit 0. `WatchInvalidations` answers `UNIMPLEMENTED`.
