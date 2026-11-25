# Capturing mutations

With capture on, every mutating request that turbopuffer accepted is
published to Kafka, as it was forwarded upstream: physical namespace,
injected encryption fields, no credential. Reads are never captured.

## How it works

Envoy mirrors each mutation to the `tpx-bridge` sidecar on
`127.0.0.1:9090` and sends its access log entry for the same request to
`127.0.0.1:9091`. The bridge joins the two by request id, so it knows the
upstream status, and publishes only 2xx outcomes. The mirror is
fire-and-forget: a slow or absent bridge never delays or fails a client
request. Measured cost on the request path: about 0.1 ms at p50.

[deploy/envoy/module.yaml](../../deploy/envoy/module.yaml) is the Envoy
side. The ext_proc backend does not capture yet.

Envoy holds a mirror's body until the bridge reads it, and it puts no
buffer limit on a mirror. If the bridge falls behind, every mirror in
flight holds its whole body in Envoy. Mirrors of bodies over 256 KiB, or
of unknown length, therefore go to a second cluster, `tpx_bridge_large`.
That cluster allows 32 mirrors in flight, and 8 more while a worker
connects to the bridge. Past that, Envoy drops the mirror and never delays
the write. A drop shows in `tpx_bridge_gap_total` and in Envoy's
`cluster.tpx_bridge_large.upstream_rq_pending_overflow`. Raise the
cluster's `circuit_breakers` limits if your large writes legitimately run
more than 32 at once. Each mirror added costs up to one body of memory in
Envoy. Smaller mirrors keep Envoy's default of 1,024 in flight, at most
256 MiB. Order across the two clusters can break only while a mirror waits
for a connection to the bridge (ADR 0011, P12.14).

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
| `dead_letter_topic` | `tpx.mutations.dlq` | Records the bridge could not place (no outcome before `join_timeout_ms`, or a duplicate request id) |
| `spool_dir`, `spool_max_bytes` | `/var/lib/tpx-bridge/spool`, 10 GiB | Disk buffer while Kafka is unreachable |
| `inline_cap_bytes` | 768 KiB | Larger bodies go to `claim_check` and the record carries its URL and SHA-256 |
| `max_body_bytes` | 256 MiB | A larger mirrored body is dropped (`body_too_large`); one under it streams to `claim_check` as it arrives, holding about 15 MiB |
| `claim_check` | local directory | `{"kind":"s3"\|"gcs","bucket":...,"prefix":...}` or `{"kind":"local","dir":...}` |
| `gap_alert_threshold` | 0 | Raise `tpx_bridge_gap_alert` once more than this many mutations were lost |
| `kafka` | `{}` | Extra librdkafka settings |

Object store credentials come from the environment, as the S3 and GCS
clients read them. A SASL password goes in the `kafka` map
(`sasl.password`), so mount a config that holds one as a secret. The bridge
never prints a setting's value, only its name.

On S3 or GCS, add a lifecycle rule that expires objects under
`<prefix>*/partial/` and aborts incomplete multipart uploads after a day:
a mirror cut off mid-body can leave one behind (ADR 0011).

Give the spool a persistent volume. A bridge restart then resumes from the
spool; a lost spool loses what it held, and the gap counter says how much.

## Records

- Key: the physical namespace. Records for one namespace keep their order.
- Value: the body as forwarded, or empty with a `claim-check` header.
- Headers: `tpx-version`, `request-id`, `tenant-id`, `logical-ns`,
  `physical-ns`, `region`, `route`, `status`, `captured-at` and more (see `docs/specs/P09-capture-bridge/contracts.md`).
- Delivery is at least once. Consumers must deduplicate by `request-id`.

## Health

`GET :9092/ready` and `GET :9092/metrics`. Watch
`tpx_bridge_gap_total` (mutations seen by Envoy that never reached Kafka),
`tpx_bridge_dead_letters_total`, `tpx_bridge_spooled_bytes` and
`tpx_bridge_unacked`.
