# P13 contracts

Nothing in `tpx-core`, the resolver proto or the capture record changes. A
record built from a capture stream is the record P09 builds.

## The capture stream (filter to bridge)

One HTTP/2 request on the bridge's mirror cluster per captured request.

The stream starts with `end_stream = false`, even for a bodyless request,
and only the trailers end it (P13.2).

Request headers, set by the filter:

| Header | Value |
|---|---|
| `:method`, `:path` | the forwarded request's, after the rewrite |
| `content-type` | the forwarded request's, when present |
| `x-request-id` | Envoy's request id |
| `x-tpx-tenant`, `x-tpx-logical-ns`, `x-tpx-physical-ns`, `x-tpx-cluster`, `x-tpx-route` | as the filter sets them on the forwarded request |
| `x-tpx-capture` | `1`: the outcome comes in the trailers, answer at once |

Never `authorization`, the configured credential headers, or anything
from filter state (ADR 0012).

Request body: the forwarded body, byte for byte, less the `encryption`
(or `dest_encryption`) member the filter inserted and its comma (ADR
0032). The tenant's key name never reaches the stream.

Request trailers, sent when the upstream response headers arrive:

| Trailer | Value |
|---|---|
| `x-tpx-status` | the upstream status, three digits |

Response, from the bridge:

- Headers at once: `200` once the stream has a place in its namespace's
  queue. `503` when the bridge cannot take it (its join is full). `400`
  for invalid identity headers, which the filter treats as a refusal.
- Then, while it reads the body, response data: each frame an 8-byte
  little-endian total of the body bytes read so far, at least every
  64 KiB and once at the end of the body.
- Then, for a 2xx `x-tpx-status`, the response ends with the trailer
  `x-tpx-ack: spooled` once the record is in the spool, or
  `x-tpx-ack: failed` when it could not be. For any other status the
  response ends without an ack, and the filter does not wait for it.

## Filter configuration (`capture`, JSON, in the filter config)

```json
{
  "capture": {
    "cluster": "tpx_bridge",
    "admit_timeout_ms": 5000,
    "max_unacked_bytes": 67108864,
    "stream_window_bytes": 4194304
  }
}
```

Absent, the filter does not capture, as now without a bridge.

## `tpx-filter`

```rust
/// A capture stream as the filter drives it. Implemented by the module
/// over the SDK's `start_http_stream`, and by `FakeActions`.
pub trait CaptureStream {
    /// Open a stream on `cluster`, not ended; `None` when Envoy could not
    /// create it.
    fn capture_start(&mut self, cluster: &str, headers: &[(&str, &[u8])]) -> Option<u64>;
    /// Send a request body part on the stream, less what `strip` drops
    /// (the inserted encryption member, ADR 0032); returns how many bytes
    /// were sent.
    fn capture_body(&mut self, stream: u64, part: BodyPart, strip: &mut Strip) -> u64;
    /// Send the outcome trailer, which ends the request.
    fn capture_trailers(&mut self, stream: u64, status: u16);
    /// Abandon the stream.
    fn capture_reset(&mut self, stream: u64);
}

/// What the bridge said, delivered to the filter by the module with the
/// stream's handle: `Filter::on_capture(&mut self, a, stream, event)`.
pub enum CaptureEvent {
    /// Response headers, with their status.
    Headers(u16),
    /// The bridge has read this many body bytes in all.
    Read(u64),
    /// The response ended; `ack` is its `x-tpx-ack` trailer, if any.
    Done { ack: Option<Ack> },
    /// The stream was reset or timed out.
    Reset,
}

pub enum Ack { Spooled, Failed }
```

Data is never sent with `end_stream`: the stream ends with its trailers
(P13.2). `EnvoyActions` gains `CaptureStream` as a supertrait, and
`continue_encoding` to release a held response. `Spawn` gains
`wake_after(delay, resume)`, for retries and the admission deadline.
`Filter` gains `on_capture` and `on_stream_complete`, which resets a
stream still open. `Metric::Capture(CaptureMetric)` counts `admitted`,
`queued`, `retried`, `capture_unavailable` and `capture_lost`; the module
exports it as `tpx_capture_total{event}`.

`ErrorCode::CaptureUnavailable` answers `503` with the usual local reply
body. It is added to `tpx-core`'s error codes. That is the one `tpx-core`
change, a new variant, with its ADR (0031), fakes and every match in the
same commit.

The ext_proc backend implements `CaptureStream` as never opening a stream
and refuses a config with a `capture` block.

## Bridge

`MIRROR_STREAMS: u32 = 1024`, the HTTP/2 streams one connection may carry.
`Mirrors::handle` answers a stream carrying `x-tpx-capture: 1` with
streaming response headers at once, and builds its record from the
trailer's status. Since P13.9 a request without it is refused `400` and
counted as `tpx_bridge_dropped_total{reason="not_a_capture_stream"}`: an
Envoy still mirroring as in P09 is visible rather than silently
dead-lettered. The access-log service, its listener and the config's
`access_log_listen` are gone; a config that still sets it is refused at
start, which is the point: the Envoy beside it needs P13's bootstrap too.
