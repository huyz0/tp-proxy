# 0037. The ext_proc backend captures on its own connection to the bridge

Status: Accepted
Date: 2026-11-26
Plan task: P17.7 in [P17](../plan/phases/P17-review-high-findings.md). Extends [ADR 0031](0031-captured-writes-wait-for-the-bridge.md) to the ext_proc backend; reverses P13's decision to leave it out.

## Context

ADR 0031 made a captured write wait for the bridge: the filter opens a
capture stream before the write goes upstream, streams the body to it as
it goes, and holds a 2xx until the bridge says the record is spooled. The
module does this through Envoy's own HTTP/2 client, on the bridge's
cluster. The ext_proc service has no Envoy to ask, so P13 left capture
out of it and its config refused a `capture` block. The review of
2026-11-26 (H8) called that a gap: a deployment that chose ext_proc to
avoid a custom Envoy build lost capture, and with it replay. Huy chose on
2026-11-26 to build it in P17.

Three things differ from the module:

1. **No cluster.** Nothing in the service can open a stream on an Envoy
   cluster.
2. **Messages, not calls.** Envoy waits for an answer to each message
   for at most `message_timeout` (1 s in the deploy config), and fails
   the request when it passes. A captured write may be held for longer:
   up to `admit_timeout_ms` (5 s) at its headers, `ack_timeout_ms` (15 s)
   at a body chunk or at its response headers.
3. **Threads.** The filter's capture budget is one per Envoy worker, in a
   thread local with no lock. The service's runtime moves a stream's task
   between threads, so a stream charged on one thread could be released
   on another, leaving the first thread's budget charged forever.

## Decision

- **The service keeps one HTTP/2 connection to the bridge**, named by
  `--bridge HOST:PORT`, opened on the first capture and again after it
  closes or a stream fails on it, with `TCP_NODELAY` as the bridge's own
  listener sets, a 2 s connect timeout, and HTTP/2 pings every 10 s (5 s
  to answer) so a bridge that vanished without a reset is replaced. A config
  with a `capture` block and no `--bridge` fails to start. The block's
  `cluster` becomes the capture streams' `:authority` only.
- **Each capture stream is a task on that connection.** What the brain
  sends goes into the stream's body; what the bridge answers (status,
  read reports, the ack trailer, a reset) comes back to the stream's task
  as the same `CaptureEvent`s the module delivers, beside its wake. A
  bridge that cannot be reached resets the stream, which the brain treats
  as a refusal and retries, as it does in Envoy.
- **A captured request asks for the phases capture needs**: its body
  streamed (as a scanned write's is) and its response headers, whose
  status ends the capture stream. (Apart from capture, an async copy, and
  any request sent with `Prefer: respond-async`, asks for its response
  headers so the `202`'s `Location` is mapped, H7.)
- **Each hold tells Envoy to wait**: Envoy restarts its message timer for
  every message it sends and takes one override per message, so for each
  message that arrives while a captured request is held, the service
  sends one `override_message_timeout` of the
  brain's own limit, `max(admit_timeout, ack_timeout)` plus a second, at
  most 60 s. The generated configs set `max_message_timeout: 60s` to
  allow it. The brain answers or gives up before Envoy does, so a slow
  bridge is the brain's 503 or `capture_lost`, never Envoy's 500.
- **The brain's budget has a home chosen by the host.** `Brain::new`
  keeps one per thread for Envoy; `Brain::new_shared_budget` keeps one
  for the process behind a mutex, and the ext_proc service uses it.
  `max_unacked_bytes` then bounds the whole service rather than one
  worker.

## Alternatives rejected

- **Leave capture to the module and say so.** Simple, and what P13 did,
  but a deployment that cannot run a custom Envoy then has no capture and
  no replay. Huy chose to build it.
- **Mirror from Envoy (`request_mirror_policies`) beside ext_proc.** A
  mirror is fire and forget: nothing holds the write for the bridge, which
  is what ADR 0031 exists for.
- **A thread-per-core runtime so the thread-local budget holds.** It would
  pin each gRPC stream to a thread and give up the work stealing the
  service relies on under uneven load, to save one uncontended lock per
  captured request.
- **Answer Envoy and hold nothing**, sending the outcome later. Envoy has
  then already forwarded the write: an unspooled 2xx is the loss ADR 0031
  removed.

## Consequences

- Capture, the capture tier and replay work on both backends. The capture
  tier runs on ext_proc with a second service on the comparison
  listener.
- A captured write on ext_proc pays one more message round trip than an
  uncaptured one (its response headers), on top of the bridge's own wait,
  which both backends pay. Measured on 2026-11-26 it adds 1.35 ms p50,
  as the module's capture does (1.4 to 1.5 ms), under the same 2 ms
  budget ([docs/product/perf](../product/perf/README.md#capture-on-ext_proc)).
- The ext_proc service now reads its request headers with the brain's
  changes applied, as Envoy's own view is in the module, so a capture
  stream carries the routed request's headers.
- `tpx_capture_total{event}` is on the service's `/metrics` under the
  module's name.
