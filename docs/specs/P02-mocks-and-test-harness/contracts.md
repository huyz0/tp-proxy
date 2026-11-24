# P02 contracts

P02 changes no `tpx-core` trait, the resolver proto or the capture record.
What later phases code against is the mock's wire behaviour, the testkit API
and two `xtask` commands.

## The mock turbopuffer (`tpx-mock-tpuf`)

Image `tpx-mock-tpuf:dev` (`cargo xtask images mock-tpuf`), port 8080.

| Variable | Default | Meaning |
| --- | --- | --- |
| `MOCK_LISTEN` | `0.0.0.0:8080` | listen address |
| `MOCK_LATENCY_MS` | `0` | added before every turbopuffer route answers |
| `MOCK_CONTEXT_FIELD` | `encryption_context` | name of the context field in `encryption` |

Behaviour, in the order the mock applies it to a turbopuffer route:

1. Recorded, whatever happens next.
2. `MOCK_LATENCY_MS`.
3. Namespace faults: `fault-<status>-*` answers that status with turbopuffer's
   error body, `slow-<ms>-*` waits then answers normally, `reset-*` closes the
   connection without a response.
4. No `Authorization: Bearer <non-empty>`: 401 `missing bearer token`. The key
   itself is not checked.
5. A body that is not JSON or breaks `spec/openapi.yml`: 400
   `spec_violation: <where>: <what>`, recorded with `violation` set. Unknown
   top-level write fields pass, as on turbopuffer.
6. The route. Errors are `{"status":"error","error":"..."}`. The mock's own
   limits answer 400 `mock_unsupported: <what>` (conditional writes,
   `group_by`, aggregations other than `Count`, filter operators beyond
   comparisons, `And`, `Or`, `Not`, multi-query `rerank_by`).

Encryption: the write that creates a namespace fixes its encryption
(`{"mode":"default"}` when none is sent). A later write that names a different
mode, key or context answers 400; one that names none is accepted. Metadata
reports `encryption` in the spec's shape, with the context under
`MOCK_CONTEXT_FIELD`.

Queries rank by `["id"|<attr>, "asc"|"desc"]`; any other `rank_by` (vector,
BM25) ranks by id ascending. Rows carry `id` plus `include_attributes` (`true`
or a list), or everything but `exclude_attributes`.

Control routes, never recorded, delayed or faulted:

| Route | Answer |
| --- | --- |
| `GET /_mock/requests` | `{"requests":[{method, path, query, headers:[[name, value]...], body, status, violation}]}`, oldest first, header names lowercase, every header kept |
| `DELETE /_mock/requests` | 204; forgets the recording and every namespace |
| `GET /_mock/health` | 200 `ok` |

## minifugu

Image `tpx-minifugu:0.2.2` (`cargo xtask images minifugu`), port 8787. Needs
any non-empty bearer key. Answers an unknown write field with 400
`unsupported write field <name>`, and reports CMEK in metadata as
`{"cmek":{"key_name":...}}`, not in the spec's shape.

## `tpx-testkit`

```rust
// services: what to start, as data
pub fn mock_tpuf() -> Service;                       // alias "mock", 8080
pub fn minifugu() -> Service;                        // alias "minifugu", 8787
pub fn envoy(bootstrap: &str, listen_port: u16, module_image: Option<&str>) -> Service;
pub fn redpanda() -> Service;                        // Kafka on 9092, in-network only
impl Service {
    pub fn with_env(self, key: &str, value: &str) -> Self;
    pub fn with_alias(self, alias: &str) -> Self;
}

// containers: start on a per-test network, wait until ready
pub fn network_name(test: &str) -> String;
pub async fn start(service: Service, network: &str) -> Result<Running, String>;
impl Running {
    pub fn internal_addr(&self) -> String;           // "<network>-<alias>:<port>"
    pub async fn url(&self) -> Result<String, String>;          // from the host
    pub async fn url_on(&self, port: u16) -> Result<String, String>;
    pub async fn logs(&self) -> Result<String, String>;
}

// client
impl TpufClient {
    pub fn new(base: &str, api_key: &str) -> Result<Self, String>;
    pub fn without_key(base: &str) -> Result<Self, String>;
    pub fn with_transport(base: &str, api_key: Option<&str>, t: Arc<dyn Transport>) -> Self;
    pub async fn send(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Reply, String>;
    pub async fn write / query (&self, ns: &str, body: &Value) -> Result<Reply, String>;
    pub async fn metadata / delete_namespace (&self, ns: &str) -> Result<Reply, String>;
    pub async fn list(&self, prefix: Option<&str>) -> Result<Reply, String>;
    pub async fn mock_requests(&self) -> Result<Vec<Value>, String>;
    pub async fn mock_reset(&self) -> Result<(), String>;
}
pub struct Reply { pub status: u16, pub headers: Vec<(String, String)>, pub body: Value }

// envoy
pub fn proxy_bootstrap(listen_port: u16, upstream: &str) -> Result<String, String>;
```

`Err` from `send` means the request did not complete; an error status is an
`Ok` reply.

## Commands

| Command | Contract |
| --- | --- |
| `cargo xtask images minifugu\|mock-tpuf` | Build `tpx-minifugu:0.2.2` or `tpx-mock-tpuf:dev`. With `TPX_BUILD_CA_CERT` set, every image build uses the host network, the proxy variables and that CA. |
| `cargo xtask e2e [mocks\|capture] [--no-build]` | Exit 1 before anything runs when `docker info` fails. Otherwise build each tier's images and run its `#[ignore]`d test target with `--ignored`. No tier: all of them. |
| `cargo xtask gate P02` | `ci`, coverage of `tpx-mock-tpuf` and `tpx-testkit`, `e2e mocks`, every P02 criterion traced. |
