# P13.2 findings: the SDK's side stream as a capture stream

Envoy 1.37.0, run natively, 2 workers unless noted. The bridge is a
stand-in (`harness/src/lib.rs`) that does what ADR 0031 has the bridge do:
it answers the headers at once, reads the body (optionally throttled per
stream), reads `x-tpx-status` from the trailers, and ends with the trailer
`x-tpx-ack: spooled` for a 2xx. The upstream is P01's recording upstream.
Everything runs on one 4-vCPU host, so latencies include CPU contention.

## It works, with three traps

1. **The stream must not end with data.** `send_http_stream_data(.., true)`
   ends the request, and the outcome trailers sent later are dropped: the
   bridge saw no status and never acked. Start the stream with
   `end_stream = false` even for a bodyless request, send every chunk with
   `false`, and let `send_http_stream_trailers` end it.
2. **While waiting for admission, hold the body with
   `StopIterationAndWatermark`, not `StopIterationAndBuffer`.** Buffering
   a body past the connection's buffer limit (1 MiB) gets the client a
   413.
3. **Holding the response takes the body too.** Returning `Continue` from
   `on_response_body` after `on_response_headers` returned `StopIteration`
   releases the headers. The response then completes, the filter's
   `on_stream_complete` resets the capture stream (`LocalReset`), and the
   bridge never acknowledges. While the response is held, the body must
   return `StopIterationAndBuffer`.

## Refusal happens before the upstream

| Case | Client gets | Time | Upstream saw |
|---|---|---|---|
| Bridge answers the headers 503 | 503 `capture_unavailable` | 1.6 ms | nothing |
| Nothing listening on the bridge port | 503 `capture_unavailable` (stream reset) | 1.2 ms | nothing |

So a retry loop until `admit_timeout_ms` is needed in the filter to ride
out a restart; a down bridge is detected at once.

## Added latency (1 KiB writes, 3,000 rounds, legs alternating)

| | Capture over module, paired p50 |
|---|---|
| Admission wait + ack | 218 to 230 µs |
| Ack only (forwarding without waiting for admission) | 184 µs |

The module without capture costs nothing measurable over plain Envoy
(-6 to -14 µs). The acknowledgement after the response is most of the
cost; the admission wait is about 35 µs. Against the P09 mirror's 70 to
130 µs, capture's added p50 will exceed `CAPTURE_ADDED_P50_US` (200 µs)
on this host. ADR 0031 is amended with the production measurement (P13.8).

## Memory and backpressure

32 clients sending 2 MiB writes back to back for 15 s, the bridge reading
each stream at 20 MiB/s:

| Per-stream window | Writes | Acked | Lost | Envoy heap peak |
|---|---|---|---|---|
| none | 4,627 | 4,627 | 0 | 107 MiB |
| 1 MiB | 4,620 | 4,620 | 0 | 120 MiB |

Every write waits for its ack, so the writes in flight are bounded by the
clients, and Envoy holds about two copies of each (upstream and capture).

One 97 MiB write, the bridge reading at 20 MiB/s:

| Per-stream window | Time | Envoy heap peak |
|---|---|---|
| none | 4.9 s | 108 MiB |
| 4 MiB | 4.9 s | 13 MiB |

**Envoy's async stream buffers whatever is sent on it, without bound**
(its decoder buffer limit applies only to retry buffering, and the SDK
exposes no watermark callbacks for the side stream). A single large body
is held whole. A window fixes that at no cost in throughput: the bridge
reports the bytes it has read as 8-byte little-endian totals in its
response body, and the filter holds the client's body
(`StopIterationAndWatermark`) while more than the window is sent and
unread, resuming on the next report. The per-worker budget of ADR 0031
then counts unread bytes, and Envoy holds at most `budget + window` per
worker plus the connection buffers.
