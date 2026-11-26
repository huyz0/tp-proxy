# P09 contracts

What P10 (the replayer) and anyone consuming the topic code against. P09
adds to `tpx-core` (ADR 0027) and to the forwarded request headers; it
changes no existing trait and not the resolver proto.

## The capture record (v1)

Topic `tpx.mutations` by default; dead letters go to `tpx.mutations.dlq`.

| Part | Content |
| --- | --- |
| key | the physical namespace |
| `tpx-version` | `1` |
| `request-id` | Envoy's request id, shared by the mirror and the access log entry |
| `record-id` | since P16: the bridge's id for the capture stream, unique per write; consumers deduplicate by it, or by `request-id` when it is absent |
| `tenant-id` | from `x-tpx-tenant` |
| `logical-ns` | from `x-tpx-logical-ns` |
| `physical-ns` | from `x-tpx-physical-ns`, equal to the key |
| `region` | from `x-tpx-cluster` |
| `route` | `tpx_core::Route::as_str` of a captured route: `write`, `async_copy`, `delete_namespace`, `update_schema`, `patch_metadata` |
| `method` | the HTTP method |
| `captured-at` | RFC 3339 UTC with milliseconds, from the bridge's injected clock when the record is built |
| `status` | the response status Envoy logged; on the main topic always 2xx |
| `content-type` | the mirror's, when it had one |
| `claim-check` | only when the body is over the inline cap: the object's URL (`file://`, `s3://`, `gs://`) |
| `body-sha256` | with `claim-check`: lowercase hex SHA-256 of the body |
| `dead-letter-reason` | dead-letter topic only: `no_outcome`; `duplicate_request_id` is no longer sent since P16, which matches outcomes by stream, but stays a valid value |
| value | the request body as forwarded upstream, less the injected `encryption` or `dest_encryption` member (ADR 0032), or empty with `claim-check` |
| never present | `authorization`, any configured credential header, `source_api_key`, the resolver's `key_headers` values, the tenant's KMS key name and context (ADR 0032) |

Headers are UTF-8. A v1 consumer ignores headers it does not know; any change
it cannot ignore increments `tpx-version`. The record is built only from the
typed fields below, so no other mirror header can reach it.

```rust
// tpx_core::capture
pub const VERSION: u32 = 1;
pub mod header { pub const VERSION: &str = "tpx-version"; /* ...one const per row above... */ }

pub enum DeadLetterReason { NoOutcome, DuplicateRequestId }
impl DeadLetterReason { pub const fn as_str(self) -> &'static str; pub fn parse(s: &str) -> Option<Self>; }

pub struct ClaimCheck { pub url: String, pub sha256: [u8; 32] }

pub struct RecordMeta {
    pub request_id: String,
    pub tenant: TenantId,
    pub logical: LogicalNamespace,
    pub physical: PhysicalNamespace,
    pub region: Region,
    pub route: Route,                 // is_captured()
    pub method: String,
    pub captured_at: SystemTime,
    pub status: Option<u16>,          // None only on a dead letter without an outcome
    pub content_type: Option<String>,
    pub claim_check: Option<ClaimCheck>,
    pub dead_letter: Option<DeadLetterReason>,
}

pub struct CaptureRecord { pub meta: RecordMeta, pub value: Vec<u8> }
impl CaptureRecord {
    pub fn key(&self) -> &str;                                   // physical namespace
    pub fn headers(&self) -> Vec<(&'static str, String)>;        // in table order
    pub fn decode<'a>(key: &[u8], headers: impl IntoIterator<Item = (&'a str, &'a [u8])>, value: Vec<u8>)
        -> Result<Self, DecodeError>;
}
pub enum DecodeError { Version(String), Missing(&'static str), Invalid(&'static str), KeyMismatch }

pub fn rfc3339_millis(t: SystemTime) -> String;
pub fn parse_rfc3339_millis(s: &str) -> Option<SystemTime>;
```

`Debug` on a record shows the value's length, never its bytes.

## The producer seam

```rust
pub enum Topic { Mutations, DeadLetter }

pub trait Producer: Send + Sync {
    /// Queue `record`. Records queued in order with the same key are
    /// delivered in that order. The returned `Ack` resolves when the broker
    /// has acknowledged it (acks=all).
    fn enqueue(&self, topic: Topic, record: &CaptureRecord) -> Result<Ack, ProduceError>;
}
pub struct Ack(/* boxed future */);
impl Ack { pub fn new(f: impl Future<Output = Result<(), ProduceError>> + Send + 'static) -> Self; pub fn ready(r: Result<(), ProduceError>) -> Self; }
impl Future for Ack { type Output = Result<(), ProduceError>; }
pub enum ProduceError { Full, Rejected(String), Failed(String) }   // messages never hold a secret
```

Implementations: `tpx_bridge::kafka::KafkaProducer` (rdkafka) and
`tpx_testkit::InMemoryProducer` (records per topic; can hold acks, fail the
next N enqueues, or fail acks).

## The forwarded request

`tpx-filter` sets `x-tpx-route: <Route::as_str>` on the routed request when
`route.is_captured()`, beside P07's `x-tpx-tenant`, `x-tpx-logical-ns`,
`x-tpx-physical-ns` and `x-tpx-cluster`. A client's `x-tpx-route` is removed
with every other client `x-tpx-*` header.

## Envoy (`tpx_testkit::envoy::Capture`)

```rust
pub struct Capture<'a> {
    pub mirror: &'a str,           // host:port of the bridge's mirror receiver (HTTP/2, prior knowledge)
    pub access_log: &'a str,       // host:port of its access-log receiver (gRPC, HTTP/2)
    pub compare_port: Option<u16>, // a second module listener without capture, for AC7
}
// ModuleBootstrap gains `capture: Option<Capture<'a>>`.
```

## `tpx-bridge`

```bash
tpx-bridge --config /etc/tpx/bridge.json
```

The config file, with defaults:

```json
{
  "mirror_listen": "127.0.0.1:9090",
  "access_log_listen": "0.0.0.0:9091",
  "admin_listen": "0.0.0.0:9092",
  "spool_dir": "/var/lib/tpx-bridge/spool",
  "brokers": "localhost:9092",
  "topic": "tpx.mutations",
  "dead_letter_topic": "tpx.mutations.dlq",
  "inline_cap_bytes": 786432,
  "max_body_bytes": 268435456,
  "join_timeout_ms": 5000,
  "max_pending": 10000,
  "max_pending_bytes": 1073741824,
  "spool_max_bytes": 10737418240,
  "spool_segment_bytes": 67108864,
  "gap_alert_threshold": 0,
  "claim_check": { "kind": "local", "dir": "/var/lib/tpx-bridge/claims" },
  "kafka": {}
}
```

`kafka` holds extra `librdkafka` settings (TLS, SASL, client id). It is
applied after the defaults `compression.type=zstd` and
`compression.level=1` (ADR 0036), so it can change the codec; the
idempotence and ack settings are applied after it and cannot be overridden.
The producer's `message.max.bytes` is `inline_cap_bytes` plus 64 KiB for
headers, and the brokers' message limit (`message.max.bytes`, or the
topic's `max.message.bytes`) must be at least that. With the default cap it
fits a broker's default limit of about 1 MiB; raising the cap means raising
the brokers' limit too, or every large write is rejected and counted as
`rejected` and a gap.

`claim_check` is `{"kind":"local","dir":...}`, `{"kind":"s3","bucket":...,"prefix":...}`
or `{"kind":"gcs","bucket":...,"prefix":...}`; S3 and GCS take credentials
from the environment, as their SDKs do. Objects are named by
content, `<prefix><physical-ns>/<sha256 hex>`, so a retry rewrites the same
object and the name carries nothing from the request.

Admin port: `GET /metrics` (Prometheus text) and `GET /ready`.

| Metric | Labels |
| --- | --- |
| `tpx_bridge_outcomes_total` | `route`, `class` (`2xx`, `other`) |
| `tpx_bridge_published_total` | `route` |
| `tpx_bridge_dropped_total` | `reason`: `status`, `mirror_incomplete`, `overflow`, `body_too_large`, `invalid_mirror`, `spool_full`, `spool_error`, `rejected` |
| `tpx_bridge_refused_total` | `reason`: `spool_full` (since P16): a capture stream refused at its headers, before turbopuffer saw the write; the filter retries it, so one write can count several times |
| `tpx_bridge_dead_letters_total` | `reason` |
| `tpx_bridge_spooled_bytes` | (gauge) bytes in the spool not yet released |
| `tpx_bridge_unacked` | (gauge) records in the spool Kafka has not acknowledged |
| `tpx_bridge_pending` | (gauge) mirrors waiting in the join |
| `tpx_bridge_gap_total` | `route`: a 2xx outcome whose record was never built |
| `tpx_bridge_gap_alert` | (gauge) 1 when `gap_total` exceeds `gap_alert_threshold` |
