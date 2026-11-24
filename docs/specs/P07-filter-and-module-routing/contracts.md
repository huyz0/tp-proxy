# P07 contracts

What P08 and P11 code against. P07 changes one `tpx-core` contract: it adds
`ErrorCode::UpstreamResponseInvalid` (ADR 0021, with P07.4).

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

pub enum CacheResult { Hit, Stale, Miss, Negative }            // as_str: hit, stale, miss, negative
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
| `decision_header` | `false` | add `x-tpx-decision` to routed responses |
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
