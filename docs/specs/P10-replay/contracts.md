# P10 contracts

P10 adds the `tpx-replay` crate and changes no `tpx-core` trait, no
resolver proto and not the capture record. It reads the v1 record exactly
as [P09's contracts](../P09-capture-bridge/contracts.md) define it.

## The binary

```bash
tpx-replay --config /etc/tpx/replay.json            # run the job
tpx-replay offsets --config /etc/tpx/replay.json    # print the topic's end offsets
```

Exit status: 0 when the job reached its stop position (or was stopped by
SIGINT or SIGTERM) and committed; 1 when it stopped on a failed record, on
a Kafka error while running, or when its final commit failed; 2 on a usage
or config error, when Kafka cannot be set up, or when the proxy address or
a header value cannot be used. An unreachable proxy is not found at setup:
its records fail `retries_exhausted`, so the job exits 1.

`offsets` prints `{"offsets":{"0":120,"1":87}}`: per partition, the offset
the next record will get. Saved to a file, it is a valid `start.offsets_file`.

## The job config

```json
{
  "job": "acme-orders-to-globex",
  "brokers": "redpanda:9092",
  "topic": "tpx.mutations",
  "kafka": {},
  "proxy": "http://127.0.0.1:10000",
  "source": { "tenant": "acme", "namespaces": { "orders": "orders_copy" } },
  "target": {
    "headers": { "x-tenant": "globex" },
    "secret_headers": { "authorization": "/run/secrets/globex-token" }
  },
  "start": "earliest",
  "stop": "now",
  "copies": { "enabled": false, "sources": {} },
  "on_failure": "stop",
  "rate_per_second": null,
  "max_in_flight": 16,
  "retry": { "initial_ms": 100, "max_ms": 10000, "max_attempts": 20 },
  "dedupe_window": 65536,
  "report": null
}
```

| Field | Meaning, default |
| --- | --- |
| `job` | required; `[A-Za-z0-9._-]{1,128}`. The consumer group is `tpx-replay.<job>`: its committed offsets are the checkpoint |
| `brokers`, `topic` | `localhost:9092`, `tpx.mutations` |
| `kafka` | extra `librdkafka` consumer settings (TLS, SASL). `bootstrap.servers`, `group.id`, `enable.auto.commit`, `enable.auto.offset.store`, `isolation.level` (`read_committed`) and `auto.offset.reset` (`earliest`) are set after it and cannot be overridden. `Debug` and a refused setting's error name keys, never values |
| `proxy` | required; `http://host:port` of a tp-proxy listener |
| `source` | required, one of: `{"tenant": T, "namespaces": {logical: target logical}}` or `{"physical": {physical: target logical}}`. Target names must be distinct |
| `target.headers` | identity headers sent with every request, values in the config. `authorization`, `proxy-authorization` and `cookie` are refused here: they go in `secret_headers` |
| `target.secret_headers` | header name to a file holding its value (trailing newline trimmed), read once at start; values are `SecretString` |
| `start` | where a job with no committed offsets begins: `"earliest"`, `{"timestamp": RFC 3339}`, `{"offsets": {partition: offset}}`, `{"offsets_file": path}` (the `offsets` output). Partitions missing from `offsets` begin at the earliest |
| `stop` | `"now"`: stop at the end offsets read when the job starts; `"follow"`: run until signalled |
| `copies` | `enabled: false` skips records that depend on source state. With `true`, `sources` maps each physical copy source to the logical name the target identity knows it by |
| `on_failure` | `"stop"` (default) or `"skip"` |
| `rate_per_second` | `null` for none, else the most records started per second across the job |
| `max_in_flight` | namespaces sent to at once (one write each), 1 to 1024 |
| `retry` | backoff from `initial_ms` doubling to `max_ms`, `retry-after` (seconds) taken when larger; after `max_attempts` sends the record fails |
| `dedupe_window` | recent request ids remembered to drop repeats |
| `report` | path of the JSON Lines report, or `null` for stdout |

Unknown fields are refused. No field takes a turbopuffer key: the proxy
holds those.

## What is sent

| Route | Method and path |
| --- | --- |
| `write` | `POST /v2/namespaces/{target}` |
| `async_copy` | `POST /v2/namespaces/{target}/async` (only with `copies.enabled`) |
| `delete_namespace` | `DELETE /v2/namespaces/{target}` |
| `update_schema` | `POST /v1/namespaces/{target}/schema` |
| `patch_metadata` | `PATCH /v1/namespaces/{target}/metadata` |

Headers: the record's `content-type`, `target.headers`, `target.secret_headers`.
Nothing else from the record is sent. The body is the record value (or its
claim-checked object) with every top-level `encryption` and
`dest_encryption` member removed on `write` and `async_copy`, and, for an
opted-in copy, `copy_from_namespace` (string, or its object's
`source_namespace`), `branch_from_namespace` and `source_namespace`
replaced through `copies.sources`. `source_region` is left as captured.

## The report

One JSON object per line, per selected record, in completion order:

```json
{"partition":0,"offset":41,"request_id":"9f0c...","route":"write","source":"t_acme__orders","target":"orders_copy","outcome":"applied","status":200,"attempts":1}
{"partition":0,"offset":42,"request_id":"a11e...","route":"write","source":"t_acme__orders","target":"orders_copy","outcome":"applied","status":200,"attempts":3,"conditional":["upsert_condition"],"rows":{"rows_affected":0}}
{"partition":0,"offset":43,"request_id":"9f0c...","route":"write","source":"t_acme__orders","target":"orders_copy","outcome":"skipped","reason":"duplicate"}
{"partition":1,"offset":7,"outcome":"failed","reason":"claim_check_mismatch","request_id":"..","route":"write","source":"..","target":".."}
```

`reason` on a skip: `duplicate`, `depends_on_source`. On a failure:
`undecodable` (no request id or namespaces then), `not_replayable` (a
record whose status or dead-letter header says it was never applied),
`claim_check_unreadable`,
`claim_check_mismatch`, `invalid_body`, `unmapped_source`, `rejected` (a
non-retried status, with `status` and the upstream's `error` message, at
most 256 bytes), `retries_exhausted`. Records outside the selector are not
reported, only counted as `ignored`.

The last line is the summary, also written to stderr:

```json
{"summary":{"applied":500,"skipped":0,"failed":0,"ignored":12,"conditional":0,"lag":0,"stopped":"end"}}
```

`stopped` is `end`, `failure` or `signal`; `lag` is the records left between
the committed offsets and the end offsets when the job stopped. After a
signal, writes still in flight 20 s later (`STOP_GRACE`, P12) are abandoned
uncommitted and counted as `abandoned`, present only when not zero; a
restart sends them again.

## The library

The binary is a thin shell over seams that tier 1 tests drive with fakes.

```rust
// tpx_replay::config
pub struct Job { /* the fields above, parsed */ }
impl Job {
    pub fn parse_with(text: &str, files: &dyn Files) -> Result<Self, ConfigError>; // files: secret_headers, offsets_file
    pub fn load(path: &Path) -> Result<Self, ConfigError>; // parse_with the real disk
}

// tpx_replay::body
pub struct Shaped { pub body: Vec<u8>, pub depends_on_source: bool, pub conditional: Vec<&'static str> }
pub fn reshape(route: Route, body: &[u8], sources: Option<&BTreeMap<PhysicalNamespace, LogicalNamespace>>)
    -> Result<Shaped, BodyError>;

// tpx_replay::source: the Kafka seam
pub struct Polled { pub partition: i32, pub offset: i64, pub key: Vec<u8>, pub headers: Vec<(String, Vec<u8>)>, pub value: Vec<u8> }
pub trait Source {
    fn next(&mut self) -> impl Future<Output = Result<Option<Polled>, SourceError>> + Send; // None: stop position reached
    fn commit(&mut self, next: &BTreeMap<i32, i64>, wait: Wait) -> Result<(), SourceError>; // Background while running, Sync at the end (P12)
    fn lag(&self, next: &BTreeMap<i32, i64>) -> u64;
}
// KafkaSource (rdkafka) and, for tests, MemorySource.

// tpx_replay::send: the proxy seam
pub struct Request { pub method: &'static str, pub path: String, pub content_type: Option<String>, pub body: Bytes }
pub struct Reply { pub status: u16, pub retry_after: Option<Duration>, pub body: Bytes }
pub trait Transport: Send + Sync {
    fn send(&self, req: &Request) -> impl Future<Output = Result<Reply, TransportError>> + Send;
}
// HttpTransport (hyper, HTTP/1.1) adds the target headers.

// tpx_replay::run
pub trait Sink { fn outcome(&mut self, o: &Outcome); } // report::JsonLines writes the report lines
pub async fn run<S: Source, T: Transport>(job: &Job, source: &mut S, transport: &T,
    claims: &dyn Claims, sink: &mut dyn Sink, stop: impl Future<Output = ()>) -> Summary;
```
