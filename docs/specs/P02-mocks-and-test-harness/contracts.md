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
| `GET /_mock/requests` | `{"requests":[{method, path, query, headers:[[name, value]...], body, body_len, body_text, status, violation}]}`, oldest first, header names lowercase, every header kept; `body` is `null` past 8 MiB and `body_text` (the exact bytes) is set only for UTF-8 bodies up to 64 KiB (P08) |
| `DELETE /_mock/requests` | 204; forgets the recording and every namespace |
| `GET /_mock/health` | 200 `ok` |

## minifugu

Image `tpx-minifugu:0.2.2` (`cargo xtask images minifugu`), port 8787. Needs
any non-empty bearer key. Answers an unknown write field with 400
`unsupported write field <name>`, and reports CMEK in metadata as
`{"encryption":{"cmek":{"key_name":...}}}`, not in the spec's shape (P08
checked this against the running image).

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
pub fn network_name(test: &str) -> String;        // "tpx-<test>-<pid>-<n>"
impl Network {                                    // removed on drop
    pub async fn create(test: &str) -> Result<Self, String>;
    pub async fn create_with(test: &str, program: &[&str]) -> Result<Self, String>; // another docker CLI
    pub fn name(&self) -> &str;
}
pub async fn start(service: Service, network: &Network) -> Result<Running, String>;
impl Running {                                    // removed on drop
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

// scan: pair every call with a positive control
pub fn assert_absent(label: &str, text: &str, needles: &[&str]) -> Result<(), String>;
```

`TpufClient` and `Request` print `[redacted]` for the key in `Debug`.
`list` percent-encodes the prefix.

`Err` from `send` means the request did not complete; an error status is an
`Ok` reply.

## Commands

| Command | Contract |
| --- | --- |
| `cargo xtask images minifugu\|mock-tpuf` | Build `tpx-minifugu:0.2.2` or `tpx-mock-tpuf:dev`. With `TPX_BUILD_CA_CERT` set, every image build uses the host network, the proxy variables and that CA. |
| `cargo xtask e2e [mocks\|capture] [--no-build]` | Exit 1 before anything runs when `docker info` fails. Otherwise build each tier's images and run its `#[ignore]`d test target with `--ignored`. No tier: all of them. |
| `cargo xtask gate P02` | `ci`, coverage of `tpx-mock-tpuf` and `tpx-testkit`, `e2e mocks`, every P02 criterion traced. |

## Known limits

Each is fine for P02's tests and is named here so the phase that needs more
does not find it by surprise.

- The mock serves HTTP/1.1 only. Architecture step 4 has the proxy speak
  HTTP/2 to turbopuffer; P07 adds h2c to the mock before testing that leg.
- The fixed latency sleeps on tokio's blocking pool (512 threads by default),
  so above that concurrency requests queue and the latency grows. A
  concurrency sweep past 512 raises `max_blocking_threads` first.
- An accept error (for example `EMFILE`) ends the mock's server.
- A body over 256 MiB gets 413 and is not recorded.
- `start` writes container files through the system temp directory; once a
  bootstrap carries a secret (P07), that moves to a private temp directory.
