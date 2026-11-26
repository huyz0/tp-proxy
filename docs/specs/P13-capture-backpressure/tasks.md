# P13 tasks

One task, one commit, every commit green.

| ID | Task | Status |
|---|---|---|
| P13.1 | Spec, ADR 0031, gate row | done |
| P13.2 | Spike: the SDK's side stream in Envoy 1.37 under a slow receiver: memory per stream, data buffered unbounded or not, added latency of the two round trips | done |
| P13.3 | Bridge: capture streams answered at once, read progress reported, outcome from trailers, ack after the spool; 1,024 streams per connection | done |
| P13.4 | Filter: `CaptureStream`, `CaptureEvent`, the admission and ack state machine and the per-worker budget; `ErrorCode::CaptureUnavailable` | done |
| P13.5 | Module: the SDK side stream wired to the filter | done |
| P13.6 | Bootstrap: mirror policies removed, the bridge cluster's limits, the filter's `capture` config, deploy config regenerated | done |
| P13.7 | e2e: the capture tier on the new path, AC2 to AC7 | done |
| P13.8 | Measure AC1 (capacity tier, slow bridge) and AC8 (added latency), ADR 0031 amended with the numbers and the budget | done |
| P13.9 | The bridge's access-log join and the mirror receiver removed, docs on the capture-stream path | done |
| P13.10 | Review fixes: no body upstream after a stream lost on a source resolve, inline resets swallowed in the module, chunked writes charged a window, a dropped stream's join entry given up, a 64 KiB window floor, durability and budget docs | done |
| P13.11 | Records carry no key name: the filter strips the member it inserted from the capture stream (ADR 0032) | done |
| P13.12 | Records are zstd-compressed by default, the codec overridable in the `kafka` settings (ADR 0036) | done |
