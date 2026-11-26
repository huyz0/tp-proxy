# P13 spec: capture backpressure

Source: [docs/plan/phases/P13-capture-backpressure.md](../../plan/phases/P13-capture-backpressure.md).
Decision: [ADR 0031](../../decisions/0031-captured-writes-wait-for-the-bridge.md),
which supersedes the mirror half of ADR 0011.

## Problem

Capture exists for replay and replication. Since P09 it has been
fire-and-forget: Envoy mirrors a captured request to the bridge and never
waits for it. When the bridge reads more slowly than writes arrive, Envoy
holds every mirror's body with no buffer limit. Under saturated 2 MiB
captured writes on the capacity host, Envoy's heap reached 2 GB, and past
Envoy's 1,024 mirrors in flight it drops mirrors, which the bridge counts as
gaps. Capping mirrors bounds the memory but drops more captures. Huy chose
the other trade: a captured write waits for the bridge, and nothing the
proxy answered 2xx is lost.

## Scope

In:

- **The capture stream.** For each captured route, the filter opens a
  stream to the bridge cluster with `start_http_stream`. It carries the
  identity headers the mirror carried (`x-request-id`, `x-tpx-tenant`,
  `x-tpx-logical-ns`, `x-tpx-physical-ns`, `x-tpx-cluster`, `x-tpx-route`)
  and never the credential.
- **Admission at the headers.** A captured request is forwarded upstream
  only after the bridge has answered the stream's headers (`200`). Until
  then the request waits. A refusal, reset or timeout before that point
  retries until `admit_timeout_ms` (default 5,000) has passed since the
  request was routed, then the client gets `503 capture_unavailable` and
  turbopuffer sees nothing.
- **The body.** Every body byte forwarded upstream, after the rewrite, is
  also sent on the capture stream, in order. That covers captured routes
  the scanner does not rewrite.
- **The outcome.** When the upstream response headers arrive, the filter
  sends the status as the stream's trailers (`x-tpx-status`). For a 2xx,
  it holds the response headers until the bridge ends its answer with
  `x-tpx-ack: spooled`. For any other status, it releases the response at
  once and the bridge publishes nothing.
- **The window.** The bridge reports the bytes it has read as 8-byte
  little-endian totals in its response body. The filter holds the client's
  body while more than `stream_window_bytes` (default 4 MiB) is sent and
  unread.
- **The budget.** A per-worker count of the body bytes of captured
  requests whose streams have not ended, `max_unacked_bytes` (default
  64 MiB). A captured request is admitted only if its `content-length`
  fits. A request with no length is charged one window at admission and
  each byte it sends past that, and a request larger than the budget is
  admitted when its worker has nothing else in flight. A request that does
  not fit waits at its headers, first come first served per worker. The
  wait counts towards `admit_timeout_ms`.
- **The bridge.** A stream with `x-tpx-capture: 1` is answered with
  response headers at once, and its body is read as before (inline, or
  streamed to the claim-check store over the inline cap). Its record is
  built from the trailer's status instead of the access-log join. Once the
  record is in the spool, the answer ends with `x-tpx-ack: spooled`. A
  record that cannot be spooled ends with `x-tpx-ack: failed`.
- **Envoy's configuration.** The routes lose `request_mirror_policies`.
  The bridge's mirror cluster stays HTTP/2, with circuit breakers set above
  what the budget admits. The bridge allows 1,024 streams per connection,
  so that one worker's streams share one connection (hyper's default is
  200).
- **Metrics.** The filter counts admission waits, refusals, and captures
  lost after the upstream answered (`capture_lost`, the only loss left).
  The bridge keeps its counters, and counts capture streams.

Out:

- ext_proc capture, which P09 left out.
- A Kafka acknowledgement before the answer. The client's 2xx waits for
  `spooled`: the record is in the spool and the spool has fsynced its
  batch (`fdatasync` per append, as in P09). That is ADR 0028's level 2,
  which ADR 0031 delivers for every captured write.
- Ordering across concurrent writes to one namespace, which was never
  defined. Sequential writes are ordered because the client waits for each
  answer.
- Removing the access log as a request-outcome source for other uses. Only
  the bridge's join is removed (P13.8).

## Acceptance criteria

Each criterion is declared, in the bold form `cargo xtask trace` reads,
in the commit that adds its test.

- **P13-AC1** Given a bridge that publishes more slowly than 8 clients
  send 2 MiB captured writes for 20 s, when the run ends, then every write
  answered 2xx has a record, the bridge counts no gap, and Envoy's heap
  peak stays under `workers × max_unacked_bytes` plus 64 MiB.
- **P13-AC2** Given a captured write, when the client receives its 2xx,
  then the bridge has already spooled its record.
- **P13-AC3** Given a stopped bridge, when a captured write arrives, then
  it waits `admit_timeout_ms` and gets `503 capture_unavailable`, and
  turbopuffer receives nothing.
- **P13-AC4** Given a bridge restarted while writes arrive, when it is back
  within `admit_timeout_ms`, then every write gets a 2xx and has a record.
- **P13-AC5** Given a captured write turbopuffer refuses, when the 4xx
  arrives, then the client gets it without waiting for the bridge, and no
  record is published.
- **P13-AC6** Given a bridge that fails after the upstream answered, when
  the stream resets, then the client still gets the upstream's answer and
  the filter counts `capture_lost`.
- **P13-AC7** Given 1,000 sequential captured writes to one namespace,
  alternating small and large bodies with namespace deletes, when consumed,
  then the records are in the order sent (P09-AC4 on the new path).
- **P13-AC8** Given a small captured write, when measured as P09-AC7 is,
  then capture adds at most `CAPTURE_ADDED_P50_US` at p50. ADR 0031 records
  the measured value, and raises the budget if the round trips need it.
- **P13-AC9** Given queries and other routes that are not captured, when
  measured, then they open no capture stream and their latency is
  unchanged.
- **P13-AC10** Given a captured write for a tenant with a KMS key, when
  its record is published, then the record's body is the client's body
  (namespaces rewritten) without the injected encryption member, so no key
  name reaches the stream, the spool or Kafka (ADR 0032).
- **P13-AC11** Given the default bridge config, when the producer is
  built, then it is configured for zstd level 1 and librdkafka accepts
  it; given `compression.type` in the `kafka` settings, the operator's
  codec wins; and replay reads zstd batches (ADR 0036).

## Settled by the spike (P13.2)

[spikes/p13-capture-stream/FINDINGS.md](../../../spikes/p13-capture-stream/FINDINGS.md):

- The side stream must start with `end_stream = false` and end with the
  trailers, never with data. While waiting for admission the body is held
  with a watermark, not buffered (413). While the response is held, its
  body is held too, or `Continue` releases the headers.
- Envoy's async stream buffers whatever is sent on it without bound, so a
  97 MiB write was held whole (108 MiB). A per-stream window fixes it at
  no cost in throughput (13 MiB): the bridge reports the bytes it has read
  in its response body, and the filter holds the client's body while more
  than `stream_window_bytes` (default 4 MiB) is sent and unread. Each
  stream holds at most its charge unread, so Envoy holds at most the
  budget plus one window per worker (the oversized request admitted
  alone), plus connection buffers.
- A refused or unreachable bridge gives the client a 503 in under 2 ms,
  before the upstream sees anything.
- On the shared 4-vCPU host, capture added 218 to 230 µs at p50 to a
  1 KiB write: about 35 µs for the admission and the rest for the
  acknowledgement. That is over the 200 µs budget. On the production
  path, with the join and the spool's fsync, P13.8 measured 1.4 to 1.5 ms,
  and ADR 0031 raised the budget to 2,000 µs.
