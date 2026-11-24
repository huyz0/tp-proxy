# P07 contracts

What P08 and P11 code against. P07 changes one `tpx-core` contract: it adds
`ErrorCode::UpstreamResponseInvalid` (ADR 0023, with P07.4).

## `tpx-filter`: the seams

```rust
pub struct RequestHeaders; // one byte buffer + one span table, names lowercased; Debug shows names only
impl RequestHeaders {
    pub fn with_capacity(headers: usize, bytes: usize) -> Self;
    pub fn from_pairs<'a, I: IntoIterator<Item = (&'a [u8], &'a [u8])>>(pairs: I) -> Self where I::IntoIter: Clone;
    pub fn push(&mut self, name: &[u8], value: &[u8]);
    pub fn iter(&self) -> impl Iterator<Item = (&[u8], &[u8])>;
    pub fn get(&self, name: &str) -> Option<&[u8]>;      // first value
    pub fn get_str(&self, name: &str) -> Option<&str>;
    pub fn len(&self) -> usize; pub fn is_empty(&self) -> bool;
    pub fn to_resolve_headers(&self) -> Vec<Header>;      // a miss only
}
impl tpx_cache::HeaderSource for RequestHeaders;

pub enum HeadersStatus { Continue, Stop }
pub enum BodyStatus { Continue, Buffer, Watermark }
pub trait Resume: Send { fn resume(self: Box<Self>); }        // the SDK scheduler's commit
pub type Task = Pin<Box<dyn Future<Output = ()> + Send + 'static>>;
pub trait Spawn: Send + Sync { fn spawn(&self, task: Task); } // the module's runtime

pub enum CacheResult { Hit, Stale, Miss, Negative }            // as_str: hit, stale, miss, negative; P07 reports a cached refusal as Replied(tenant_refused), so Negative is reserved
pub enum Outcome { Routed(CacheResult), Replied(ErrorCode) }   // as_str: the result or the code
pub enum Metric {
    Request { route: Option<Route>, outcome: Outcome },        // one per request
    ResolverLatency(Duration),                                 // one per miss waited on
}
pub const fn route_label(route: Option<Route>) -> &'static str; // "unknown" for None

pub trait EnvoyActions {
    fn request_headers(&self) -> RequestHeaders;                // called once per request
    fn set_request_header(&mut self, name: &str, value: &[u8]);
    fn remove_request_header(&mut self, name: &str);
    fn set_filter_state(&mut self, key: &str, value: &[u8]);
    fn clear_route_cache(&mut self);
    fn send_local_reply(&mut self, reply: LocalReply);
    fn continue_decoding(&mut self);
    fn resumer(&mut self) -> Box<dyn Resume>;
    fn response_status(&self) -> Option<u16>;
    fn response_header(&self, name: &str) -> Option<Vec<u8>>;  // mapped routes only
    fn set_response_header(&mut self, name: &str, value: &[u8]);
    fn remove_response_header(&mut self, name: &str);
    fn take_response_body(&mut self) -> Vec<u8>;                // buffered body, drained
    fn append_response_body(&mut self, body: &[u8]);
    fn metric(&mut self, metric: Metric);
}
```

`tpx_filter::fake` holds `FakeActions` (a request and response header map,
filter state, local reply, continue and resume counts, metrics) and
`FakeSpawner` (holds tasks until `run().await`).

## `tpx-filter`: the config

The JSON in Envoy's `filter_config` (a `google.protobuf.StringValue`).
Unknown fields are refused.

| Field | Default | Meaning |
| --- | --- | --- |
| `resolver_socket` | `/run/tpx/resolver.sock` | the resolver's Unix socket |
| `resolver_deadline_ms` | `50` | the whole budget for one resolve |
| `cache_capacity` | `100000` | entries per cache map |
| `cache_ttl_cap_secs` | `300` | cap on every cache TTL |
| `credential_headers` | `[]` | client credential headers removed before forwarding; `authorization` always is |
| `credential_files` | `{}` | `secret_ref` to the file Envoy mounts with that turbopuffer key |
| `context_field` | `encryption_context` | for P08 |
| `decision_header` | `false` | add `x-tpx-decision: route=<route>; cache=<hit\|stale\|miss>; region=<region>` to every response of a request the module routed, the ADR 0023 502 replacement and Envoy's own replies to it included; never to the module's local replies; no tenant, no namespace |
| `runtime_threads` | `1` | threads in the module's Tokio runtime |

```rust
pub struct FilterConfig { /* the fields above, pub */ }
impl FilterConfig {
    pub fn parse(bytes: &[u8]) -> Result<Self, ConfigError>;
    pub fn resolver_deadline(&self) -> Duration;
    pub fn cache_ttl_cap(&self) -> Duration;
    pub fn settings(&self, credentials: HashMap<String, SecretString>) -> Settings;
}
pub struct Settings { pub strip: Vec<Box<str>>, pub credentials: HashMap<String, SecretString>, pub decision_header: bool }
pub enum ConfigError { Json(String), Invalid(&'static str) }
```

## `tpx-filter`: the filter

```rust
pub const TENANT_HEADER: &str = "x-tpx-tenant";
pub const LOGICAL_HEADER: &str = "x-tpx-logical-ns";   // absent for List
pub const PHYSICAL_HEADER: &str = "x-tpx-physical-ns"; // absent for List
pub const CLUSTER_HEADER: &str = "x-tpx-cluster";      // the grant's region
pub const CREDENTIAL_STATE: &str = "tpx.credential";   // filter state, the turbopuffer key
pub const OWN_PREFIX: &[u8] = b"x-tpx-";               // client copies removed

pub struct Brain<R>; // one per filter config
impl<R: Resolver + 'static> Brain<R> {
    pub fn new(cache: Cache, resolver: Arc<R>, spawner: Arc<dyn Spawn>,
               clock: Arc<dyn Clock>, settings: Settings) -> Arc<Self>;
    pub fn cache(&self) -> &Cache;
    pub fn filter(self: &Arc<Self>) -> Filter<R>; // one per stream
}
pub struct Filter<R>;
impl<R: Resolver + 'static> Filter<R> {
    pub fn on_request_headers(&mut self, a: &mut impl EnvoyActions) -> HeadersStatus;
    pub fn on_request_body(&mut self) -> BodyStatus;           // Watermark while resolving
    pub fn on_scheduled(&mut self, a: &mut impl EnvoyActions); // after a resume: route or reply, then continue
    pub fn is_resolving(&self) -> bool;
    pub fn on_response_headers(&mut self, a: &mut impl EnvoyActions, end_of_stream: bool) -> HeadersStatus;
    pub fn on_response_body(&mut self, a: &mut impl EnvoyActions, end_of_stream: bool) -> BodyStatus;
}
```

The request, in order: classify (404 `route_not_supported` for no route,
and for `Write` and `AsyncCopy` until P08); cache lookup (fresh or stale:
route now, a stale ticket spawns `Cache::refresh`; refused: 403; miss: spawn
`Cache::resolve`, return `Stop`); permission (403
`operation_not_permitted`); path rewrite (502 `invalid_grant` if the grant
has no physical name or list prefix for the route); credential (502
`invalid_grant` for an unknown `secret_ref` or an empty key); then remove
every `x-tpx-*` header, `authorization` and `credential_headers`, and
`accept-encoding` on list and metadata; set `:path`, the four `x-tpx-*`
headers and `tpx.credential`; clear the route cache.

The response: a 2xx list or metadata response with a body is buffered
(`content-length` removed) and mapped; one that cannot be mapped, or is
compressed, becomes 502 `upstream_response_invalid` (ADR 0023). Everything
else passes through unbuffered.

## `tpx-core`: the error mapping table

`ErrorCode` gains `UpstreamResponseInvalid` (502, `upstream_response_invalid`);
`ErrorCode::ALL` is `[Self; 10]` (ADR 0023).

## `tpx-module-sdk` and `tpx-module`

`libtpx_module.so`, loaded as `dynamic_module_config: { name: tpx_module }`
with any `filter_name`. The SDK is `envoy-proxy-dynamic-modules-rust-sdk` at
git tag `v1.37.0`.

```rust
pub fn new_http_filter_config<EC: EnvoyHttpFilterConfig, EHF: EnvoyHttpFilter>(
    envoy: &mut EC, name: &str, config: &[u8]) -> Option<Box<dyn HttpFilterConfig<EHF>>>;
pub struct Actions<'a, EHF>;   // EnvoyActions over the SDK handle
pub struct RuntimeSpawner;     // Spawn onto the filter config's Tokio runtime
```

Per filter config: parse `FilterConfig`, read `credential_files` (trimmed,
non-empty, UTF-8; the error names the ref and path, never the contents),
start a multi-thread Tokio runtime of `runtime_threads` threads, start
`GrpcResolver` on it, build the cache and the brain. Any failure is logged
and fails the config load. A miss's resume is the SDK scheduler's commit of
event 1.

Metrics (ADR 0019): `tpx_requests_total{route,outcome}`,
`tpx_local_replies_total{code}`, histogram `tpx_resolver_latency_us`, and
gauges `tpx_cache_hits`, `_stale_hits`, `_misses`, `_negative_hits`,
`_joins`, `_evictions`, `_refresh_errors`, set from `CacheStats` at most
once a second when a stream completes.

## Measurement seam

`tpx_filter::null::NullActions` implements `EnvoyActions` with no-ops
beside the request headers, recording only `replied: Option<u16>` and
`edits: usize`. The instruction bench (`filter_query_hit`,
`filter_fixture`) and `tpx-filter/tests/alloc.rs` drive a real `Filter`
through it (ADR 0025).
