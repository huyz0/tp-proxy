# Capturing mutations

With capture on, every mutating request that turbopuffer accepted is
published to Kafka, as it was forwarded upstream but without the
injected encryption fields: physical namespace, no credential, no key
name. Replay resolves the tenant again and the proxy injects its key then
(ADR 0032). Reads are never captured.

## How it works

The filter streams each mutation to the `tpx-bridge` sidecar on
`127.0.0.1:9090`, an HTTP/2 stream of its own beside the request (ADR
0031). The bridge takes a stream's tenant and namespaces as the filter
states them, so only Envoy may reach that port: `mirror_listen` defaults
to loopback, and if you set another address, allow only Envoy to it with
a network policy. Anyone else who reaches it can forge records that
replay writes into a tenant. Only once the bridge has taken the stream does the request go
upstream. The stream's trailers carry turbopuffer's status, and for a 2xx
the client's answer waits until the bridge says the record is spooled to
disk. So a captured 2xx always has its record, and only 2xx outcomes are
published.

Capture is no longer free on the request path: about 1.4 ms at p50 on a
shared Docker host, half of it the spool's fsync (ADR 0031 has the
breakdown). A slow bridge slows writes rather than losing captures. A
stopped one fails them: a write waits `admit_timeout_ms` for the bridge,
then gets `503 capture_unavailable` before turbopuffer sees it. If the
bridge fails after turbopuffer has applied a write, the client still gets
turbopuffer's answer and the filter counts `capture_lost`.

The filter's `capture` block turns it on:

| Field | Default | Meaning |
|---|---|---|
| `cluster` | `tpx_bridge` | The bridge's cluster, HTTP/2 |
| `admit_timeout_ms` | 5000 | How long a write waits for the bridge before `503 capture_unavailable` |
| `ack_timeout_ms` | 15000 | Once admitted, how long a write waits on a silent bridge (no read report while its body is held, no acknowledgement while its 2xx is held). Past it, a held 2xx goes on counted `capture_lost`, and a body not yet all upstream is given up with 503. Keep it above twice the bridge's `join_timeout_ms` |
| `max_unacked_bytes` | 64 MiB | Per Envoy worker, the captured writes admitted at once: each counts its `content-length`, at most `stream_window_bytes`, until its record is spooled; writes past it wait |
| `stream_window_bytes` | 4 MiB | Bytes one stream may have sent and the bridge not yet read |

Envoy holds at most `workers × (max_unacked_bytes + stream_window_bytes)`
for capture. A large write is charged one window, so a worker can have
`max_unacked_bytes / stream_window_bytes` of them (16 by default) streaming
at once, and the bridge holds about 15 MiB for each one it claim-checks:
size its memory for `workers × 16 × 15 MiB` at peak. [deploy/envoy/module.yaml](../../deploy/envoy/module.yaml) is
the Envoy side, the bridge's cluster included. The ext_proc backend
captures too, on its own connection to the bridge (`tpx-extproc --bridge
HOST:PORT`, [deploy.md](deploy.md#the-ext_proc-backend)); there one budget
of `max_unacked_bytes` covers the whole service.

## The bridge

```bash
tpx-bridge --config /etc/tpx-bridge/config.json
```

[deploy/bridge/config.json](../../deploy/bridge/config.json) is a production
starting point: two brokers, SASL over TLS, bodies over the inline cap
claim-checked to S3. Every field has a default; the ones you will change:

| Field | Default | Meaning |
|---|---|---|
| `brokers` | `localhost:9092` | Bootstrap servers |
| `topic` | `tpx.mutations` | Accepted mutations |
| `dead_letter_topic` | `tpx.mutations.dlq` | Records the bridge could not place (a stream that ended with no outcome, after `join_timeout_ms`) |
| `spool_dir`, `spool_max_bytes` | `/var/lib/tpx-bridge/spool`, 10 GiB | Disk buffer while Kafka is unreachable. Within a margin of the limit (`max_pending_bytes` plus about 1 GiB of records decided but not yet spooled, at most a quarter of it) new capture streams are refused, so captured writes get 503 before they are applied |
| `inline_cap_bytes` | 768 KiB | Larger bodies go to `claim_check` and the record carries its URL and SHA-256 |
| `max_body_bytes` | 512 MiB | turbopuffer's own write limit. A larger body is dropped (`body_too_large`), and the filter counts its write as `capture_lost`; one under it streams to `claim_check` as it arrives, holding about 15 MiB |
| `claim_check` | local directory | `{"kind":"s3"\|"gcs","bucket":...,"prefix":...}` or `{"kind":"local","dir":...}` |
| `gap_alert_threshold` | 0 | Raise `tpx_bridge_gap_alert` once more than this many mutations were lost |
| `kafka` | `{}` | Extra librdkafka settings. Records are zstd-compressed at level 1 unless this sets `compression.type` (or `compression.codec`), for example to `lz4` or `none` (ADR 0036). The level stays 1 for another codec unless `compression.level` is set too. Consumers need zstd support (Kafka 2.1 or later) |

Object store credentials come from the environment, as the S3 and GCS
clients read them. A SASL password goes in the `kafka` map
(`sasl.password`), so mount a config that holds one as a secret. The bridge
never prints a setting's value, only its name.

On S3 or GCS, add a lifecycle rule that expires objects under
`<prefix>*/partial/` and aborts incomplete multipart uploads after a day:
a stream cut off mid-body can leave one behind (ADR 0011).

Give the spool a persistent volume. A bridge restart then resumes from the
spool; a lost spool loses what it held, and the gap counter says how much.

Stop the bridge with SIGTERM and give it time. It stops taking capture
streams at once (captured writes retry and then get 503, before
turbopuffer sees them), waits for the streams it already admitted to be
spooled, for up to twice `join_timeout_ms` plus a second, then flushes
Kafka for up to 5 s. With the defaults that is 16 s, so set a
`terminationGracePeriodSeconds` of at least 20. A bridge killed sooner
loses the captures of the writes it had admitted, and the filter counts
them as `capture_lost`.

## Records

- Key: the physical namespace. A client's writes that follow one another keep their order, unless one was answered after its ack timed out (`capture_lost`); concurrent writes to one namespace arrive in the order they completed, which is no promise about the order turbopuffer applied them ([ADR 0035](../decisions/0035-capture-records-leave-in-completion-order.md)).
- Value: the body as forwarded, less the injected encryption member (ADR
  0032), or empty with a `claim-check` header.
- Headers: `tpx-version`, `request-id`, `record-id`, `tenant-id`, `logical-ns`,
  `physical-ns`, `region`, `route`, `status`, `captured-at` and more (see `docs/specs/P09-capture-bridge/contracts.md`).
- Delivery is at least once. Consumers must deduplicate by `record-id`, one per write; two writes can share a `request-id`. A record from a bridge older than P16 has no `record-id`, so use its `request-id`.

## Health

`GET :9092/live` fails once a pipeline task has stopped, and the bridge
then exits non-zero; `GET :9092/ready` also fails while the spool is full
([operations.md](operations.md#health-checks)). `GET :9092/metrics` has
the counters. Watch
`tpx_bridge_gap_total` (successful mutations that never reached Kafka),
`tpx_bridge_dead_letters_total`, `tpx_bridge_spooled_bytes` and
`tpx_bridge_unacked`. On Envoy's side, `tpx_capture_total{event}` counts
`queued` writes (waiting for the budget), `capture_unavailable` refusals
and `capture_lost` writes. A rising
`tpx_bridge_dropped_total{reason="not_a_capture_stream"}` means an Envoy
still mirrors as before P13 and needs the new bootstrap.
