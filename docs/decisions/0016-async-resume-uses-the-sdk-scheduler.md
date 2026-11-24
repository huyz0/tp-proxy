# 0016. A cache miss resumes through the SDK scheduler from the module's runtime

Status: Accepted
Date: 2026-11-24
Plan question: Q1 in [P01](../plan/phases/P01-envoy-spike.md). Confirms [0003](0003-a-cache-miss-pauses-and-resumes-asynchronously.md).

## Context

ADR 0003 makes a cache miss pause the stream and resume asynchronously. That
works only if the Envoy v1.37.0 Rust SDK can stop at the header phase, finish
work on another thread, and resume the stream. P01 tested this on stock
`envoyproxy/envoy:v1.37.0` with one worker
(`spikes/p01-envoy`, findings in `spikes/p01-envoy/FINDINGS.md`).

## Decision

On a miss, `on_request_headers` takes `envoy.new_scheduler()`, spawns the
resolve on the module's own Tokio runtime, and returns `StopIteration`. When
the resolve finishes, the task calls `scheduler.commit(id)`. `on_scheduled`
runs on the stream's worker, applies the rewrite, and calls
`continue_decoding()`. While paused, `on_request_body` returns
`StopIterationAndWatermark`. Body that arrived during the pause is edited in
`on_scheduled` through the buffered-body calls, before `continue_decoding`.

Measured result (P01-AC1, probe `p01_ac1_pause_resume_off_worker`, passing):
32 concurrent requests, each paused 50 ms, all completed in **56.6 to 58.0 ms**
on one worker (budget 150 ms). An unrelated request sent during the pause was
answered in **0.9 to 3.1 ms**, before any paused request resumed. Fifty
clients that disconnected mid-pause caused no forwarded request and no crash
(`p01_q1_client_gone_during_pause`). The cross-thread handoff costs **80 to
120 µs p50** over the hit path on a 4 vCPU VM (three-leg bench with a 0 ms
resolve).

## Consequences

- Hits never leave the worker. Only misses pay the handoff, and they already
  pay a resolver round trip.
- Returning `Continue` from the data phase while paused would release the
  stopped headers, so the module's body handler must know whether it is
  paused.
- `tokio::time` has millisecond granularity (a 50 ms sleep overshot by about
  2 ms). Resolver deadlines are checked against the clock.
- The module owns a small Tokio runtime per filter config (ADR 0003's
  "delicate code"). The scheduler handle is `Send + Sync`, so it can be
  dropped on any thread. A commit for a stream that is already gone is
  harmless: nothing is forwarded and Envoy keeps serving (the SDK documents
  that `on_scheduled` is skipped then; the probe did not observe it directly).

## Alternatives rejected

**SDK HTTP callout to the resolver exposed as an Envoy cluster.** Also works:
the probe resumed from `on_http_callout_done`. A real round trip through it
was only 40 to 60 µs slower than a 0 ms runtime resolve, so it has no latency
edge. It would also force the resolver behind an HTTP or gRPC front on an
Envoy cluster instead of ADR 0004's Unix-socket gRPC. It stays as the
fallback.

**ext_proc for misses.** Not needed, since the preferred answer works.
