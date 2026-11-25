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

Request body: the forwarded body, byte for byte.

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
/// One stream to the bridge, as the filter drives it. Implemented by the
/// module over the SDK's `start_http_stream`, and by `FakeActions`.
pub trait CaptureStream {
    /// Open the stream; `false` when Envoy could not create it.
    fn capture_start(&mut self, cluster: &str, headers: &[(&str, &[u8])]) -> bool;
    /// Send body bytes, `end` on the last.
    fn capture_data(&mut self, data: &[u8], end: bool);
    /// Send the outcome trailers.
    fn capture_trailers(&mut self, status: u16);
    /// Abandon the stream.
    fn capture_reset(&mut self);
}

/// What the bridge said, delivered to the filter by the module.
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

`EnvoyActions` gains `CaptureStream` as a supertrait. `Filter` gains
`on_capture(&mut self, a, CaptureEvent)`. New `Metric` variants count
admission waits, refusals (`capture_unavailable`) and `capture_lost`.

`ErrorCode::CaptureUnavailable` answers `503` with the usual local reply
body. It is added to `tpx-core`'s error codes. That is the one `tpx-core`
change, a new variant, with its ADR (0031), fakes and every match in the
same commit.

## Bridge

`MIRROR_STREAMS: u32 = 1024`, the HTTP/2 streams one connection may carry.
`Mirrors::handle` answers a stream carrying `x-tpx-capture: 1` with
streaming response headers at once, and builds its record from the
trailer's status. A stream without it is read as a P09 mirror until
P13.8 removes that path.
