# P13: Capture backpressure

**Goal.** A captured write is answered only once the bridge holds its
record, so capture never drops a successful write under load. When the
bridge falls behind, writes slow down to its pace; when it is unreachable,
they wait a few seconds and are then refused before reaching turbopuffer.

**Depends on.** P12. **Unblocks.** nothing.

Decided by Huy on 2026-11-25, after P12's capacity run showed Envoy's
fire-and-forget mirror growing to 2 GB under saturated 2 MiB captured
writes, and a cap on mirrors (PR #23, closed) trading that memory for
dropped captures:

- When large writes outrun the bridge, backpressure the write.
- When the bridge is unreachable, wait a bit, then refuse.

## Scope

- The module filter replaces Envoy's request mirror with its own stream to
  the bridge, per captured request, through the SDK's `start_http_stream`.
- It forwards the request upstream only once the bridge has answered the
  stream's headers, so a write the bridge cannot take is refused before
  turbopuffer applies it.
- It copies the body as forwarded onto that stream (less the injected
  encryption member, ADR 0032), sends the upstream
  status as the stream's trailers, and holds the client's response until
  the bridge acknowledges the record, for a 2xx only.
- A per-worker budget bounds the body bytes waiting on the bridge. A
  captured request that does not fit waits at its headers.
- The bridge answers a capture stream's headers at once, reads the outcome
  from its trailers instead of the access log, and acknowledges once the
  record is in its spool.
- Envoy's bootstrap drops the mirror policies; the access log to the
  bridge goes in a later task once nothing reads it.
- ext_proc does not capture today, and still does not.

## Tasks

| ID | Task |
| --- | --- |
| P13.1 | Spec, ADR 0031, gate row |
| P13.2 | Spike: the SDK's side stream in Envoy 1.37 under a slow receiver |
| P13.3 | Bridge: capture streams with an inline outcome, answered at once and acknowledged after the spool |
| P13.4 | Filter: the capture stream state machine and budget, sans-I/O, behind `EnvoyActions` |
| P13.5 | Module: the SDK side stream wired to the filter |
| P13.6 | Bootstrap: no mirror, the bridge cluster's limits, deploy config |
| P13.7 | e2e: the capture tier on the new path, backpressure, refusal and restart |
| P13.8 | Measure AC1 and AC8, ADR 0031 amended with the numbers |
| P13.9 | The access-log join and the mirror receiver removed, docs |
| P13.10 | Review fixes before the pull request |

## Acceptance criteria

See [the spec](../../specs/P13-capture-backpressure/spec.md).

## Gate

`cargo xtask gate P13`: `ci` passes, coverage floors hold, `xtask e2e
capture` passes, criteria traced.
