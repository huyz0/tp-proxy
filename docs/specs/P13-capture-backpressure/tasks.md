# P13 tasks

One task, one commit, every commit green.

| ID | Task | Status |
|---|---|---|
| P13.1 | Spec, ADR 0031, gate row | done |
| P13.2 | Spike: the SDK's side stream in Envoy 1.37 under a slow receiver: memory per stream, data buffered unbounded or not, added latency of the two round trips | done |
| P13.3 | Bridge: capture streams answered at once, read progress reported, outcome from trailers, ack after the spool; 1,024 streams per connection | done |
| P13.4 | Filter: `CaptureStream`, `CaptureEvent`, the admission and ack state machine and the per-worker budget; `ErrorCode::CaptureUnavailable` | done |
| P13.5 | Module: the SDK side stream wired to the filter | done |
| P13.6 | Bootstrap: mirror policies removed, the bridge cluster's limits, the filter's `capture` config, deploy config regenerated | todo |
| P13.7 | e2e: the capture tier on the new path, AC2 to AC7 | todo |
| P13.8 | Measure against main (AC1, AC8), docs, and the bridge's access-log join removed | todo |
